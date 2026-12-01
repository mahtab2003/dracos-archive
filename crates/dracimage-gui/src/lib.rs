//! `dracimage-gui` — the dracOS graphical image viewer, skeleton
//! (Phase 13 M3 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the viewer window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a viewer image before any live Wayland work.
//!
//! The decode is REAL: PNG + JPEG via the `image` crate
//! (zune-jpeg, pure Rust). A corrupt file is an honest error line,
//! never a crash and never a fake image. Zoom is fit / 50% / 100%
//! / 200% with pan, and Left/Right cycle the sibling images in
//! the same directory. Scaling is nearest-neighbour (no bilinear
//! filter yet — recorded as debt in the design doc).
//!
//! Deliberate omissions (design §6): PNG + JPEG only — no
//! WebP/GIF/TIFF yet; nearest-neighbour scaling; no rotation or
//! editing. The live xdg-shell client is M3 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
/// Frame height.
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// Title baseline.
pub const TITLE_Y: i32 = 40;
/// Info line baseline (path + dimensions + zoom + position).
pub const INFO_Y: i32 = 76;
/// Image view area.
pub const IMAGE_X0: i32 = 24;
pub const IMAGE_Y0: i32 = 96;
pub const IMAGE_X1: i32 = 1256;
pub const IMAGE_Y1: i32 = 680;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// One decoded image: RGBA8, row-major.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// RGBA8 pixels, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// Decode PNG or JPEG bytes into RGBA8. A corrupt file is an
/// honest error string, never a panic.
pub fn decode(bytes: &[u8]) -> Result<DecodedImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("cannot decode image: {e}"))?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage {
        width,
        height,
        pixels: rgba.into_raw(),
    })
}

/// True when the path names a format this viewer decodes
/// (extension check, case-insensitive).
pub fn is_image_path(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let lower = ext.to_ascii_lowercase();
            lower == "png" || lower == "jpg" || lower == "jpeg"
        }
        None => false,
    }
}

/// Zoom state: fit the view area, or a fixed percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    Fit,
    Percent(u32),
}

/// The zoom percentages `+`/`-` step through.
pub const ZOOM_STEPS: [u32; 3] = [50, 100, 200];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKey {
    ZoomIn,
    ZoomOut,
    ZoomFit,
    Zoom100,
    Next,
    Prev,
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
}

/// Pan step in display pixels.
pub const PAN_STEP: i32 = 40;

pub struct ImageViewer {
    pub path: PathBuf,
    pub image: Option<DecodedImage>,
    pub load_error: Option<String>,
    pub zoom: Zoom,
    /// Pan offset in display pixels, applied to the centred rect.
    pub pan: (i32, i32),
    /// Sibling images in the same directory, sorted.
    pub siblings: Vec<PathBuf>,
    /// Index of `path` in `siblings` (0 when it is not one).
    pub index: usize,
    pub status: String,
    pub theme: Theme,
}

impl ImageViewer {
    /// Open an image file: read + decode + collect the sibling
    /// images in the same directory. A non-image or corrupt file
    /// yields `load_error` and no image — never a panic.
    pub fn open(path: &Path, theme: Theme) -> ImageViewer {
        let mut viewer = ImageViewer {
            path: path.to_path_buf(),
            image: None,
            load_error: None,
            zoom: Zoom::Fit,
            pan: (0, 0),
            siblings: Vec::new(),
            index: 0,
            status: String::new(),
            theme,
        };
        if let Some(parent) = path.parent() {
            viewer.siblings = sibling_images(parent);
            if let Some(pos) = viewer
                .siblings
                .iter()
                .position(|p| p == path || p.file_name() == path.file_name())
            {
                viewer.index = pos;
            }
        }
        viewer.reload();
        viewer
    }

    /// (Re)read + decode `self.path`. Called by `open` and by
    /// `next`/`prev` after the path changes.
    fn reload(&mut self) {
        self.zoom = Zoom::Fit;
        self.pan = (0, 0);
        if !is_image_path(&self.path) {
            self.image = None;
            self.load_error = Some(format!(
                "unsupported image format: {} (PNG and JPEG only)",
                self.path.display()
            ));
            self.status = "unsupported format".to_string();
            return;
        }
        match fs::read(&self.path) {
            Ok(bytes) => match decode(&bytes) {
                Ok(img) => {
                    self.status = format!("{}x{}", img.width, img.height);
                    self.image = Some(img);
                    self.load_error = None;
                }
                Err(e) => {
                    self.image = None;
                    self.load_error = Some(e);
                    self.status = "decode failed".to_string();
                }
            },
            Err(e) => {
                self.image = None;
                self.load_error = Some(format!("cannot read {}: {e}", self.path.display()));
                self.status = "read failed".to_string();
            }
        }
    }

    /// Scale that fits the image inside the view area, preserving
    /// aspect (upscales small images too, like a fit-to-window).
    pub fn fit_scale(&self) -> f32 {
        let img = match &self.image {
            Some(i) => i,
            None => return 1.0,
        };
        let area_w = (IMAGE_X1 - IMAGE_X0) as f32;
        let area_h = (IMAGE_Y1 - IMAGE_Y0) as f32;
        (area_w / img.width as f32).min(area_h / img.height as f32)
    }

    /// Current scale: the fit scale, or the fixed percentage.
    pub fn scale(&self) -> f32 {
        match self.zoom {
            Zoom::Fit => self.fit_scale(),
            Zoom::Percent(p) => p as f32 / 100.0,
        }
    }

    /// Displayed rectangle (x0, y0, w, h) of the image inside the
    /// view area, after scale + pan. `None` when no image is loaded.
    pub fn displayed_rect(&self) -> Option<(i32, i32, u32, u32)> {
        let img = self.image.as_ref()?;
        let scale = self.scale();
        let w = (img.width as f32 * scale) as u32;
        let h = (img.height as f32 * scale) as u32;
        let area_w = IMAGE_X1 - IMAGE_X0;
        let area_h = IMAGE_Y1 - IMAGE_Y0;
        let x0 = IMAGE_X0 + (area_w - w as i32) / 2 + self.pan.0;
        let y0 = IMAGE_Y0 + (area_h - h as i32) / 2 + self.pan.1;
        Some((x0, y0, w, h))
    }

    pub fn apply_key(&mut self, key: ImageKey) {
        match key {
            ImageKey::ZoomIn => {
                let next = match self.zoom {
                    Zoom::Fit => Some(100),
                    Zoom::Percent(p) => ZOOM_STEPS.iter().find(|&&s| s > p).copied(),
                };
                match next {
                    Some(p) => {
                        self.zoom = Zoom::Percent(p);
                        self.pan = (0, 0);
                        self.status = format!("zoom {p}%");
                    }
                    None => self.status = "already at maximum zoom".to_string(),
                }
            }
            ImageKey::ZoomOut => {
                let next = match self.zoom {
                    Zoom::Fit => Some(50),
                    Zoom::Percent(p) => ZOOM_STEPS.iter().rev().find(|&&s| s < p).copied(),
                };
                match next {
                    Some(p) => {
                        self.zoom = Zoom::Percent(p);
                        self.pan = (0, 0);
                        self.status = format!("zoom {p}%");
                    }
                    None => self.status = "already at minimum zoom".to_string(),
                }
            }
            ImageKey::ZoomFit => {
                self.zoom = Zoom::Fit;
                self.pan = (0, 0);
                self.status = "fit to window".to_string();
            }
            ImageKey::Zoom100 => {
                self.zoom = Zoom::Percent(100);
                self.pan = (0, 0);
                self.status = "zoom 100%".to_string();
            }
            ImageKey::Next => self.step(1),
            ImageKey::Prev => self.step(-1),
            ImageKey::PanLeft => self.pan_by(-PAN_STEP, 0),
            ImageKey::PanRight => self.pan_by(PAN_STEP, 0),
            ImageKey::PanUp => self.pan_by(0, -PAN_STEP),
            ImageKey::PanDown => self.pan_by(0, PAN_STEP),
        }
    }

    fn step(&mut self, delta: isize) {
        if self.siblings.is_empty() {
            self.status = "no other images in this folder".to_string();
            return;
        }
        let n = self.siblings.len() as isize;
        let next = (self.index as isize + delta).rem_euclid(n) as usize;
        self.index = next;
        self.path = self.siblings[next].clone();
        self.reload();
    }

    fn pan_by(&mut self, dx: i32, dy: i32) {
        if self.image.is_none() {
            return;
        }
        self.pan.0 += dx;
        self.pan.1 += dy;
        self.clamp_pan();
    }

    /// Clamp the pan so the displayed image still overlaps the
    /// view area by at least one pixel.
    fn clamp_pan(&mut self) {
        let (x0, y0, w, h) = match self.displayed_rect() {
            Some(r) => r,
            None => return,
        };
        // x0/y0 already include the pan; the allowed pan range
        // keeps the rect straddling the view area.
        let base_x = x0 - self.pan.0;
        let base_y = y0 - self.pan.1;
        let min_pan_x = IMAGE_X0 - (base_x + w as i32) + 1;
        let max_pan_x = IMAGE_X1 - base_x - 1;
        let min_pan_y = IMAGE_Y0 - (base_y + h as i32) + 1;
        let max_pan_y = IMAGE_Y1 - base_y - 1;
        self.pan.0 = self.pan.0.clamp(min_pan_x, max_pan_x);
        self.pan.1 = self.pan.1.clamp(min_pan_y, max_pan_y);
    }

    /// `WxH · zoom · n/m` info line, or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        let img = match &self.image {
            Some(i) => i,
            None => return self.status.clone(),
        };
        let zoom = match self.zoom {
            Zoom::Fit => "fit".to_string(),
            Zoom::Percent(p) => format!("{p}%"),
        };
        let pos = if self.siblings.is_empty() {
            String::new()
        } else {
            format!(" · {}/{}", self.index + 1, self.siblings.len())
        };
        format!("{}x{} · {zoom}{pos}", img.width, img.height)
    }

    pub fn footer_line(&self) -> String {
        "+/- zoom · f fit · 1 actual size · ←/→ previous/next image · arrows pan · Esc close"
            .to_string()
    }
}

/// Sibling images in a directory: image extensions only, sorted
/// by file name.
fn sibling_images(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() && is_image_path(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Count pixels equal to `colour` inside the given rectangle.
    pub fn count_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) == colour {
                    n += 1;
                }
            }
        }
        n
    }

    /// Count pixels NOT equal to `colour` inside the given
    /// rectangle (antialiased text has few exact-colour pixels
    /// for thin glyphs, so "something was drawn here" is the
    /// robust check).
    pub fn count_not_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) != colour {
                    n += 1;
                }
            }
        }
        n
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.push(((p >> 16) & 0xFF) as u8);
            out.push(((p >> 8) & 0xFF) as u8);
            out.push((p & 0xFF) as u8);
            out.push(((p >> 24) & 0xFF) as u8);
        }
        out
    }
}

fn blend(dst: u32, colour: u32, coverage: u8) -> u32 {
    let a = coverage as u32;
    let inv = 255 - a;
    let mix = |s: u32, d: u32| (s * a + d * inv) / 255;
    let r = mix((colour >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = mix((colour >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = mix(colour & 0xFF, dst & 0xFF);
    0xFF000000 | (r << 16) | (g << 8) | b
}

/// Load a fontdue font from a path (DejaVu Sans in this phase).
pub fn load_font(path: &Path) -> Result<fontdue::Font, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read font {}: {e}", path.display()))?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(|e| format!("cannot parse font {}: {e}", path.display()))
}

/// Advance width of `text` at `px` (fontdue metrics).
pub fn text_width(font: &fontdue::Font, text: &str, px: f32) -> f32 {
    text.chars()
        .map(|c| font.rasterize(c, px).0.advance_width)
        .sum()
}

fn draw_text(
    frame: &mut Frame,
    font: &fontdue::Font,
    text: &str,
    px: f32,
    mut x: i32,
    baseline_y: i32,
    colour: u32,
) {
    for c in text.chars() {
        let (m, cov) = font.rasterize(c, px);
        let ox = x + m.xmin;
        let oy = baseline_y - (m.ymin + m.height as i32);
        for row in 0..m.height {
            for col in 0..m.width {
                let coverage = cov[row * m.width + col];
                if coverage == 0 {
                    continue;
                }
                let px_x = ox + col as i32;
                let px_y = oy + row as i32;
                if px_x < 0 || px_y < 0 || px_x >= frame.width as i32 || px_y >= frame.height as i32
                {
                    continue;
                }
                let idx = (px_y * frame.width as i32 + px_x) as usize;
                frame.pixels[idx] = blend(frame.pixels[idx], colour, coverage);
            }
        }
        x += m.advance_width as i32;
    }
}

fn fill_rect(frame: &mut Frame, x0: u32, y0: u32, x1: u32, y1: u32, colour: u32) {
    for y in y0..y1.min(frame.height) {
        for x in x0..x1.min(frame.width) {
            frame.pixels[(y * frame.width + x) as usize] = colour;
        }
    }
}

/// Truncate `text` (from the start, with an ellipsis) so a long
/// path fits `max_width` px — the tail of a path is the useful part.
pub fn truncate_start(font: &fontdue::Font, text: &str, px: f32, max_width: f32) -> String {
    if text_width(font, text, px) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_w = text_width(font, ellipsis, px);
    let mut out = String::new();
    for c in text.chars().rev() {
        let next = format!("{c}{out}");
        if text_width(font, &next, px) + ellipsis_w > max_width {
            break;
        }
        out = next;
    }
    format!("{ellipsis}{out}")
}

pub fn render(viewer: &ImageViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &ImageViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &viewer.theme.palette;
    let bg = p.background.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let field = p.field.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);

    draw_text(
        &mut frame,
        font,
        "Image Viewer",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Path line + info line.
    let path = truncate_start(
        font,
        &viewer.path.display().to_string(),
        20.0,
        (width - 2 * CONTENT_X) as f32,
    );
    draw_text(
        &mut frame,
        font,
        &path,
        20.0,
        CONTENT_X as i32,
        INFO_Y,
        text,
    );
    let info = viewer.info_line();
    let info_w = text_width(font, &info, 20.0);
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        (width - CONTENT_X) as i32 - info_w as i32,
        INFO_Y,
        if viewer.load_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Image area: field background, then the image sampled
    // nearest-neighbour (no bilinear filter yet — design §6).
    let ax0 = IMAGE_X0.max(0) as u32;
    let ay0 = IMAGE_Y0.max(0) as u32;
    let ax1 = (IMAGE_X1 as u32).min(width);
    let ay1 = (IMAGE_Y1 as u32).min(height);
    fill_rect(&mut frame, ax0, ay0, ax1, ay1, field);
    if let (Some(img), Some((dx0, dy0, dw, dh))) = (&viewer.image, viewer.displayed_rect()) {
        let scale = viewer.scale();
        for y in ay0..ay1 {
            for x in ax0..ax1 {
                let rx = x as i32 - dx0;
                let ry = y as i32 - dy0;
                if rx < 0 || ry < 0 || rx >= dw as i32 || ry >= dh as i32 {
                    continue;
                }
                let sx = (rx as f32 / scale) as u32;
                let sy = (ry as f32 / scale) as u32;
                if sx >= img.width || sy >= img.height {
                    continue;
                }
                let idx = ((sy * img.width + sx) * 4) as usize;
                let r = img.pixels[idx];
                let g = img.pixels[idx + 1];
                let b = img.pixels[idx + 2];
                let a = img.pixels[idx + 3];
                let colour = 0xFF000000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
                let px_idx = (y * frame.width + x) as usize;
                frame.pixels[px_idx] = blend(frame.pixels[px_idx], colour, a);
            }
        }
    }

    // Status line (last action) above the footer.
    if !viewer.status.is_empty() && viewer.load_error.is_none() {
        draw_text(
            &mut frame,
            font,
            &viewer.status,
            16.0,
            CONTENT_X as i32,
            FOOTER_Y - 16,
            muted,
        );
    }

    // Fixed-position footer.
    draw_text(
        &mut frame,
        font,
        &viewer.footer_line(),
        16.0,
        CONTENT_X as i32,
        FOOTER_Y,
        muted,
    );
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    /// A PNG with four solid quadrants: red | green / blue | white.
    fn png_fixture(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let px = if x < w / 2 && y < h / 2 {
                    [255, 0, 0, 255]
                } else if x >= w / 2 && y < h / 2 {
                    [0, 255, 0, 255]
                } else if x < w / 2 {
                    [0, 0, 255, 255]
                } else {
                    [255, 255, 255, 255]
                };
                img.put_pixel(x, y, image::Rgba(px));
            }
        }
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    /// A JPEG gradient (black → white left to right). Lossy, so
    /// tests read it back within a tolerance, never exact bytes.
    fn jpeg_fixture(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = (x * 255 / w.max(1)) as u8;
                img.put_pixel(x, y, image::Rgb([v, v, v]));
            }
        }
        let mut buf = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut buf);
        enc.encode(&img.into_raw(), w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        buf
    }

    fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dracimage-gui-test-{name}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn decode_png_quadrants_exact() {
        let bytes = png_fixture(320, 240);
        let img = decode(&bytes).unwrap();
        assert_eq!((img.width, img.height), (320, 240));
        // Top-left quadrant is red.
        let idx = ((60 * 320 + 80) * 4) as usize;
        assert_eq!(&img.pixels[idx..idx + 4], &[255, 0, 0, 255]);
        // Top-right is green, bottom-left blue, bottom-right white.
        let idx = ((60 * 320 + 240) * 4) as usize;
        assert_eq!(&img.pixels[idx..idx + 4], &[0, 255, 0, 255]);
        let idx = ((180 * 320 + 80) * 4) as usize;
        assert_eq!(&img.pixels[idx..idx + 4], &[0, 0, 255, 255]);
        let idx = ((180 * 320 + 240) * 4) as usize;
        assert_eq!(&img.pixels[idx..idx + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn decode_jpeg_dimensions_and_gradient_within_tolerance() {
        let bytes = jpeg_fixture(160, 120);
        let img = decode(&bytes).unwrap();
        assert_eq!((img.width, img.height), (160, 120));
        // Centre column should be mid-grey (JPEG is lossy).
        let idx = ((60 * 160 + 80) * 4) as usize;
        let v = img.pixels[idx];
        assert!(
            (100..=160).contains(&v),
            "centre pixel {v} should be mid-grey"
        );
        // Left edge dark, right edge bright.
        let idx = ((60 * 160 + 2) * 4) as usize;
        assert!(img.pixels[idx] < 40, "left edge should be dark");
        let idx = ((60 * 160 + 157) * 4) as usize;
        assert!(img.pixels[idx] > 210, "right edge should be bright");
    }

    #[test]
    fn decode_corrupt_bytes_is_an_honest_error() {
        assert!(decode(b"not an image at all").is_err());
        assert!(decode(&png_fixture(8, 8)[..20]).is_err());
    }

    #[test]
    fn is_image_path_by_extension() {
        assert!(is_image_path(Path::new("a.png")));
        assert!(is_image_path(Path::new("a.JPG")));
        assert!(is_image_path(Path::new("a.Jpeg")));
        assert!(!is_image_path(Path::new("a.txt")));
        assert!(!is_image_path(Path::new("a.tar")));
        assert!(!is_image_path(Path::new("a")));
    }

    #[test]
    fn fit_scale_math() {
        let dir = temp_dir("fit");
        let p = write_fixture(&dir, "w.png", &png_fixture(320, 240));
        let v = ImageViewer::open(&p, theme());
        // Area is 1232x584: min(1232/320, 584/240) = 584/240.
        let want = 584.0 / 240.0;
        assert!((v.fit_scale() - want).abs() < 1e-4, "got {}", v.fit_scale());
        let (x0, y0, w, h) = v.displayed_rect().unwrap();
        assert_eq!((w, h), (778, 584));
        assert_eq!((x0, y0), (24 + (1232 - 778) / 2, 96));
    }

    #[test]
    fn zoom_steps_and_pan_clamp() {
        let dir = temp_dir("zoom");
        let p = write_fixture(&dir, "big.png", &png_fixture(2000, 1500));
        let mut v = ImageViewer::open(&p, theme());
        assert_eq!(v.zoom, Zoom::Fit);
        v.apply_key(ImageKey::ZoomIn);
        assert_eq!(v.zoom, Zoom::Percent(100));
        v.apply_key(ImageKey::ZoomIn);
        assert_eq!(v.zoom, Zoom::Percent(200));
        v.apply_key(ImageKey::ZoomIn);
        assert_eq!(v.zoom, Zoom::Percent(200));
        assert!(v.status.contains("maximum"));
        v.apply_key(ImageKey::ZoomOut);
        assert_eq!(v.zoom, Zoom::Percent(100));
        v.apply_key(ImageKey::ZoomFit);
        assert_eq!(v.zoom, Zoom::Fit);
        v.apply_key(ImageKey::Zoom100);
        assert_eq!(v.zoom, Zoom::Percent(100));
        // Pan far right: the image must still overlap the view.
        v.apply_key(ImageKey::ZoomIn); // 200%
        for _ in 0..200 {
            v.apply_key(ImageKey::PanRight);
        }
        let (x0, _, w, _) = v.displayed_rect().unwrap();
        assert!(x0 < IMAGE_X1, "image must still overlap the view");
        assert!(
            x0 + w as i32 > IMAGE_X0,
            "image must still overlap the view"
        );
        // Pan far left the other way.
        for _ in 0..400 {
            v.apply_key(ImageKey::PanLeft);
        }
        let (x0, _, w, _) = v.displayed_rect().unwrap();
        assert!(x0 < IMAGE_X1);
        assert!(x0 + w as i32 > IMAGE_X0);
    }

    #[test]
    fn next_prev_cycles_siblings_and_wraps() {
        let dir = temp_dir("siblings");
        write_fixture(&dir, "a.png", &png_fixture(32, 32));
        let b = write_fixture(&dir, "b.png", &png_fixture(64, 32));
        write_fixture(&dir, "c.png", &png_fixture(32, 64));
        write_fixture(&dir, "notes.txt", b"not an image");
        let mut v = ImageViewer::open(&b, theme());
        assert_eq!(v.siblings.len(), 3);
        assert_eq!(v.index, 1);
        v.apply_key(ImageKey::Next);
        assert!(v.path.ends_with("c.png"));
        assert_eq!(v.image.as_ref().unwrap().height, 64);
        v.apply_key(ImageKey::Next);
        assert!(v.path.ends_with("a.png")); // wraps
        v.apply_key(ImageKey::Prev);
        assert!(v.path.ends_with("c.png"));
    }

    #[test]
    fn open_missing_and_non_image_are_honest_errors() {
        let dir = temp_dir("errors");
        let missing = dir.join("nope.png");
        let v = ImageViewer::open(&missing, theme());
        assert!(v.image.is_none());
        assert!(v.load_error.is_some());
        let txt = write_fixture(&dir, "note.txt", b"hello");
        let v = ImageViewer::open(&txt, theme());
        assert!(v.image.is_none());
        assert!(v.load_error.as_ref().unwrap().contains("unsupported"));
    }

    #[test]
    fn frame_pixels_bar_title_image() {
        let dir = temp_dir("frame");
        let p = write_fixture(&dir, "q.png", &png_fixture(320, 240));
        let v = ImageViewer::open(&p, theme());
        let font = test_font();
        let frame = render(&v, &font);
        let pal = &v.theme.palette;
        let bg = pal.background.to_argb();
        let accent = pal.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0,
            "title text"
        );
        // The four quadrants are solid: exact red/green/blue/white
        // pixels must appear inside the image area.
        let red = 0xFFFF0000;
        let green = 0xFF00FF00;
        let blue = 0xFF0000FF;
        let white = 0xFFFFFFFF;
        for (colour, name) in [
            (red, "red"),
            (green, "green"),
            (blue, "blue"),
            (white, "white"),
        ] {
            assert!(
                frame.count_in(
                    colour,
                    IMAGE_X0 as u32,
                    IMAGE_Y0 as u32,
                    IMAGE_X1 as u32,
                    IMAGE_Y1 as u32
                ) > 1000,
                "{name} quadrant missing"
            );
        }
        assert!(
            frame.count_not_in(bg, CONTENT_X, 684, 900, 704) > 0,
            "footer line"
        );
    }

    #[test]
    fn frame_error_line_shows() {
        let dir = temp_dir("frame-err");
        let txt = write_fixture(&dir, "note.txt", b"hello");
        let v = ImageViewer::open(&txt, theme());
        assert!(v.load_error.is_some());
        let font = test_font();
        let frame = render(&v, &font);
        let bg = v.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, 56, 1256, 80) > 0,
            "error/info line"
        );
    }

    #[test]
    fn next_resets_zoom_to_fit() {
        let dir = temp_dir("next-zoom");
        write_fixture(&dir, "a.png", &png_fixture(32, 32));
        let b = write_fixture(&dir, "b.png", &png_fixture(64, 32));
        write_fixture(&dir, "c.png", &png_fixture(32, 64));
        let mut v = ImageViewer::open(&b, theme());
        v.apply_key(ImageKey::ZoomIn);
        v.apply_key(ImageKey::ZoomIn);
        assert_eq!(v.zoom, Zoom::Percent(200));
        v.apply_key(ImageKey::Next);
        assert_eq!(v.zoom, Zoom::Fit);
        assert!(v.path.ends_with("c.png"));
    }

    #[test]
    fn pan_and_rect_are_noops_without_an_image() {
        let dir = temp_dir("no-image-pan");
        let missing = dir.join("nope.png");
        let mut v = ImageViewer::open(&missing, theme());
        assert!(v.image.is_none());
        assert!(v.displayed_rect().is_none());
        assert!((v.scale() - 1.0).abs() < 1e-6);
        v.apply_key(ImageKey::PanRight);
        v.apply_key(ImageKey::PanDown);
        assert_eq!(v.pan, (0, 0));
    }

    #[test]
    fn zoom_out_from_fit_goes_to_50() {
        let dir = temp_dir("zoom-out-fit");
        let p = write_fixture(&dir, "q.png", &png_fixture(64, 64));
        let mut v = ImageViewer::open(&p, theme());
        v.apply_key(ImageKey::ZoomOut);
        assert_eq!(v.zoom, Zoom::Percent(50));
        v.apply_key(ImageKey::ZoomOut);
        assert_eq!(v.zoom, Zoom::Percent(50));
        assert!(v.status.contains("minimum"));
    }

    #[test]
    fn render_at_guest_size_completes() {
        let dir = temp_dir("guest-size");
        let p = write_fixture(&dir, "q.png", &png_fixture(64, 64));
        let v = ImageViewer::open(&p, theme());
        let font = test_font();
        let frame = render_sized(&v, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = v.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }
}
