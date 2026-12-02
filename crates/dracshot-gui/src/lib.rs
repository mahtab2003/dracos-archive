//! `dracshot-gui` — the dracOS screenshot/recorder viewer, skeleton
//! (Phase 13 M6 step 1b).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the screenshots window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: `list_shots` walks one directory for `.png`
//! files and parses the PNG IHDR in-tree (8-byte signature +
//! IHDR chunk, width/height big-endian u32 at bytes 16–23) — no
//! image decode, no `image` dependency for the model. A non-PNG
//! or truncated file is skipped + counted, never fatal. Rows
//! sort newest-first by mtime.
//!
//! Capture needs the compositor's screenshot protocol and record
//! needs the compositor's frame-capture path, neither of which
//! exists yet, so both keys are honestly-labelled stubs in step 1
//! and write nothing.
//!
//! Deliberate omissions (design §9 M6e): times are UTC (the
//! Phase 12 D5 tzdata debt). The live xdg-shell client is M6
//! step 2.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
/// Info line baseline (entry count).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First entry row top.
pub const LIST_Y0: u32 = 120;
/// Entry row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The name column
/// starts 12 px in from the content edge so the selected row's
/// 4 px accent tick never covers the first glyph (the archive
/// manager's +12 rule).
pub const COL_NAME: i32 = 36;
pub const COL_SIZE: i32 = 700;
pub const COL_MODIFIED: i32 = 830;
pub const COL_DIMS: i32 = 1100;

/// One screenshot file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotEntry {
    pub path: PathBuf,
    pub name: String,
    pub size_bytes: u64,
    pub modified: u64,
    pub width: u32,
    pub height: u32,
}

impl ShotEntry {
    pub fn new(
        path: PathBuf,
        name: &str,
        size_bytes: u64,
        modified: u64,
        width: u32,
        height: u32,
    ) -> ShotEntry {
        ShotEntry {
            path,
            name: name.to_string(),
            size_bytes,
            modified,
            width,
            height,
        }
    }

    /// `1920x1080` — the DIMS column.
    pub fn dims(&self) -> String {
        format!("{}x{}", self.width, self.height)
    }
}

/// Format a byte count: "12 B" below 1024 B, "12.1 KB" / "1.5 MB"
/// with one decimal above that.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Civil date/time from an epoch (the Howard Hinnant algorithm,
/// as in `dractime`): `(year, month, day, hour, minute, second)`,
/// UTC — the Phase 12 D5 tzdata debt.
pub fn civil_from_epoch(epoch: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (epoch / 86_400) as i64;
    let secs_of_day = epoch % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (secs_of_day / 3600) as u32,
        ((secs_of_day % 3600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// Format an epoch mtime as `YYYY-MM-DD HH:MM` (UTC — the Phase
/// 12 D5 tzdata debt).
pub fn format_modified(epoch: u64) -> String {
    let (y, mo, d, h, mi, _) = civil_from_epoch(epoch);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// Parse the PNG dimensions from the first 24 bytes of a file:
/// 8-byte signature + IHDR chunk, width/height big-endian u32 at
/// bytes 16–23. `None` for a non-PNG or truncated file.
pub fn parse_png_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 {
        return None;
    }
    if bytes[..8] != SIGNATURE {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

/// Default screenshots directory: `~/Pictures/Screenshots`.
pub fn default_shots_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    PathBuf::from(home).join("Pictures").join("Screenshots")
}

/// List the screenshots in `dir`: `(entries, skipped)` — entries
/// sort newest-first by mtime. A non-PNG file (wrong extension
/// or bad IHDR) or a truncated `.png` is skipped + counted, never
/// fatal. Subdirectories are ignored. A missing/unreadable dir
/// is an empty list, not an error (the viewer reports it as a
/// load error instead).
pub fn list_shots(dir: &Path) -> (Vec<ShotEntry>, usize) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return (Vec::new(), 0);
    };
    let mut entries = Vec::new();
    let mut skipped = 0;
    for entry in read_dir.flatten() {
        let Ok(meta) = entry.metadata() else {
            skipped += 1;
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let path = entry.path();
        let is_png = path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("png"))
            .unwrap_or(false);
        if !is_png {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            skipped += 1;
            continue;
        };
        let Some((width, height)) = parse_png_dims(&bytes) else {
            skipped += 1;
            continue;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        entries.push(ShotEntry {
            path: path.clone(),
            name: entry.file_name().to_string_lossy().into_owned(),
            size_bytes: meta.len(),
            modified,
            width,
            height,
        });
    }
    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    (entries, skipped)
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Capture,
    Record,
}

pub struct ShotViewer {
    pub dir: PathBuf,
    pub entries: Vec<ShotEntry>,
    /// Non-PNG/truncated files skipped by the last load.
    pub skipped: usize,
    /// Set when the directory could not be read at all.
    pub load_error: Option<String>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub theme: Theme,
}

impl ShotViewer {
    pub fn new(theme: Theme, dir: &Path) -> ShotViewer {
        let (entries, skipped) = list_shots(dir);
        let load_error = match fs::read_dir(dir) {
            Ok(_) => None,
            Err(e) => Some(format!("cannot read {}: {e}", dir.display())),
        };
        ShotViewer {
            dir: dir.to_path_buf(),
            entries,
            skipped,
            load_error,
            selected: 0,
            top: 0,
            status: String::new(),
            theme,
        }
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn selected_entry(&self) -> Option<&ShotEntry> {
        self.entries.get(self.selected)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: ShotKey) {
        match key {
            ShotKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            ShotKey::Down => {
                if !self.entries.is_empty() && self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            ShotKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            ShotKey::PageDown => {
                if !self.entries.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.entries.len() - 1);
                    self.ensure_visible();
                }
            }
            ShotKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            ShotKey::End => {
                if !self.entries.is_empty() {
                    self.selected = self.entries.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stubs (design §9 M6e): capture needs
            // the compositor's screenshot protocol and record
            // needs the compositor's frame-capture path — neither
            // exists yet. Both report honestly and write nothing.
            ShotKey::Capture => match self.selected_entry() {
                Some(e) => {
                    self.status = format!(
                        "Capture: not yet implemented — needs the dracwm screenshot protocol ({} kept)",
                        e.name
                    );
                }
                None => {
                    self.status =
                        "Capture: not yet implemented — needs the dracwm screenshot protocol"
                            .to_string();
                }
            },
            ShotKey::Record => {
                self.status =
                    "Record: not yet implemented — needs the compositor frame-capture path"
                        .to_string();
            }
        }
    }

    /// "`N` screenshots".
    pub fn info_line(&self) -> String {
        format!("{} screenshots", self.entries.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · c capture · r record · Esc close · capture needs the dracwm screenshot protocol · record needs the frame-capture path"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, visible
    /// rows, status, footer). Long names are truncated with "…".
    pub fn visible_text(&self, font: &fontdue::Font) -> Vec<String> {
        let mut out = vec!["Screenshots".to_string(), self.info_line()];
        if let Some(err) = &self.load_error {
            out.push(err.clone());
        }
        for row in 0..VISIBLE_ROWS {
            let Some(e) = self.entries.get(self.top + row) else {
                break;
            };
            let shown = truncate_end(font, &e.name, 18.0, (COL_SIZE - COL_NAME - 8) as f32);
            out.push(shown);
            out.push(format_size(e.size_bytes));
            out.push(format_modified(e.modified));
            out.push(e.dims());
        }
        if !self.status.is_empty() {
            out.push(self.status.clone());
        }
        out.push(self.footer_line());
        out
    }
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

/// Truncate `text` (from the end, with an ellipsis) so it fits
/// `max_width` px.
pub fn truncate_end(font: &fontdue::Font, text: &str, px: f32, max_width: f32) -> String {
    if text_width(font, text, px) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_w = text_width(font, ellipsis, px);
    let mut out = String::new();
    for c in text.chars() {
        let next = format!("{out}{c}");
        if text_width(font, &next, px) + ellipsis_w > max_width {
            break;
        }
        out = next;
    }
    format!("{out}{ellipsis}")
}

/// Right-align `text` at `right_x` (its right edge): returns the
/// x to draw at.
fn right_x(font: &fontdue::Font, text: &str, px: f32, right_x: i32) -> i32 {
    right_x - text_width(font, text, px) as i32
}

pub fn render(viewer: &ShotViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &ShotViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        "Screenshots",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Info line, right-aligned.
    let info = viewer.info_line();
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (width - CONTENT_X) as i32),
        INFO_Y,
        muted,
    );

    // Load error (if any) under the info line, in accent.
    if let Some(err) = &viewer.load_error {
        let shown = truncate_end(font, err, 18.0, (width - 2 * CONTENT_X) as f32);
        draw_text(
            &mut frame,
            font,
            &shown,
            18.0,
            CONTENT_X as i32,
            INFO_Y + 24,
            accent,
        );
    }

    // Column header.
    draw_text(&mut frame, font, "NAME", 18.0, COL_NAME, HEADER_Y, muted);
    draw_text(&mut frame, font, "SIZE", 18.0, COL_SIZE, HEADER_Y, muted);
    draw_text(
        &mut frame,
        font,
        "MODIFIED",
        18.0,
        COL_MODIFIED,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "DIMS", 18.0, COL_DIMS, HEADER_Y, muted);

    // Entry rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(entry) = viewer.entries.get(idx) else {
            break;
        };
        let y0 = LIST_Y0 + row as u32 * ROW_H;
        let y1 = y0 + ROW_H;
        if idx == viewer.selected {
            fill_rect(&mut frame, CONTENT_X, y0, width - CONTENT_X, y1, field);
            // Accent tick at the left edge of the selected row.
            fill_rect(&mut frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
        }
        let baseline = (y0 + 19) as i32;
        let row_colour = if idx == viewer.selected { accent } else { text };
        let name = truncate_end(font, &entry.name, 18.0, (COL_SIZE - COL_NAME - 8) as f32);
        draw_text(
            &mut frame, font, &name, 18.0, COL_NAME, baseline, row_colour,
        );
        draw_text(
            &mut frame,
            font,
            &format_size(entry.size_bytes),
            18.0,
            COL_SIZE,
            baseline,
            muted,
        );
        draw_text(
            &mut frame,
            font,
            &format_modified(entry.modified),
            18.0,
            COL_MODIFIED,
            baseline,
            muted,
        );
        draw_text(
            &mut frame,
            font,
            &entry.dims(),
            18.0,
            COL_DIMS,
            baseline,
            muted,
        );
    }

    // Status line (last action) above the footer.
    if !viewer.status.is_empty() {
        let shown = truncate_end(font, &viewer.status, 16.0, (width - 2 * CONTENT_X) as f32);
        draw_text(
            &mut frame,
            font,
            &shown,
            16.0,
            CONTENT_X as i32,
            FOOTER_Y - 16,
            muted,
        );
    }

    // Fixed-position footer.
    let footer = truncate_end(
        font,
        &viewer.footer_line(),
        16.0,
        (width - 2 * CONTENT_X) as f32,
    );
    draw_text(
        &mut frame,
        font,
        &footer,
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
    use image::{ImageBuffer, Rgba};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracshot-gui-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write a solid-colour PNG of `w`×`h` at `path` and pin its
    /// mtime to `mtime` secs since the epoch (distinct mtimes
    /// make the newest-first sort deterministic).
    fn write_png(path: &Path, w: u32, h: u32, mtime: u64) {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(w, h, Rgba([200u8, 60, 40, 255]));
        img.save(path).unwrap();
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(mtime)))
            .unwrap();
    }

    /// Fixture dir: 3 real PNGs (1×1, 800×600, 1920×1080, distinct
    /// mtimes) + 1 non-PNG file.
    fn fixture_dir() -> PathBuf {
        let dir = tempfile_dir("shots");
        write_png(&dir.join("shot-1x1.png"), 1, 1, 1_700_000_000);
        write_png(&dir.join("shot-800x600.png"), 800, 600, 1_700_000_100);
        write_png(&dir.join("shot-1920x1080.PNG"), 1920, 1080, 1_700_000_200);
        fs::write(dir.join("notes.txt"), "not a png\n").unwrap();
        dir
    }

    #[test]
    fn list_finds_three_and_skips_the_non_png() {
        let dir = fixture_dir();
        let (entries, skipped) = list_shots(&dir);
        assert_eq!(entries.len(), 3);
        assert_eq!(skipped, 1);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"shot-1x1.png"));
        assert!(names.contains(&"shot-800x600.png"));
        assert!(names.contains(&"shot-1920x1080.PNG"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ihdr_dims_parsed_for_all_three_sizes() {
        let dir = fixture_dir();
        let (entries, _) = list_shots(&dir);
        let by_name = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert_eq!(
            (
                by_name("shot-1x1.png").width,
                by_name("shot-1x1.png").height
            ),
            (1, 1)
        );
        assert_eq!(
            (
                by_name("shot-800x600.png").width,
                by_name("shot-800x600.png").height
            ),
            (800, 600)
        );
        assert_eq!(
            (
                by_name("shot-1920x1080.PNG").width,
                by_name("shot-1920x1080.PNG").height
            ),
            (1920, 1080)
        );
        assert_eq!(by_name("shot-1920x1080.PNG").dims(), "1920x1080");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sort_is_newest_first() {
        let dir = fixture_dir();
        let (entries, _) = list_shots(&dir);
        assert_eq!(entries[0].name, "shot-1920x1080.PNG");
        assert_eq!(entries[1].name, "shot-800x600.png");
        assert_eq!(entries[2].name, "shot-1x1.png");
        assert!(entries[0].modified > entries[1].modified);
        assert!(entries[1].modified > entries[2].modified);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_png_skipped_and_counted() {
        let dir = tempfile_dir("truncated");
        write_png(&dir.join("good.png"), 10, 10, 1_700_000_000);
        fs::write(dir.join("cut.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        fs::write(dir.join("bad.png"), b"this is not a png at all........").unwrap();
        let (entries, skipped) = list_shots(&dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "good.png");
        assert_eq!(skipped, 2, "truncated + non-PNG .png both counted");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_dir_has_zero_entries() {
        let dir = tempfile_dir("empty");
        let (entries, skipped) = list_shots(&dir);
        assert!(entries.is_empty());
        assert_eq!(skipped, 0);
        let v = ShotViewer::new(theme(), &dir);
        assert_eq!(v.entry_count(), 0);
        assert!(v.load_error.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_size_boundaries() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(12_345), "12.1 KB");
        assert_eq!(format_size(1_572_864), "1.5 MB");
        assert_eq!(format_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn format_modified_known_epochs() {
        assert_eq!(format_modified(0), "1970-01-01 00:00");
        assert_eq!(format_modified(1_700_000_000), "2023-11-14 22:13");
        assert_eq!(format_modified(1_700_000_200), "2023-11-14 22:16");
    }

    #[test]
    fn parse_png_dims_rejects_short_and_wrong_magic() {
        assert!(parse_png_dims(b"").is_none());
        assert!(parse_png_dims(b"\x89PNG\r\n\x1a\n").is_none());
        assert!(parse_png_dims(b"not a png at all...........").is_none());
        let mut good = vec![0u8; 24];
        good[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        good[12..16].copy_from_slice(b"IHDR");
        good[16..20].copy_from_slice(&800u32.to_be_bytes());
        good[20..24].copy_from_slice(&600u32.to_be_bytes());
        assert_eq!(parse_png_dims(&good), Some((800, 600)));
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let dir = fixture_dir();
        let mut v = ShotViewer::new(theme(), &dir);
        v.apply_key(ShotKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(ShotKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ShotKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ShotKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(ShotKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(ShotKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(ShotKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_stub_names_the_dracwm_screenshot_protocol_and_writes_nothing() {
        let dir = fixture_dir();
        let before: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let mut v = ShotViewer::new(theme(), &dir);
        v.apply_key(ShotKey::Down); // row 1: shot-800x600.png
        v.apply_key(ShotKey::Capture);
        assert!(v.status.contains("shot-800x600.png"));
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("dracwm screenshot protocol"));
        let after: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(before, after, "Capture writes nothing");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_stub_names_the_frame_capture_path() {
        let dir = fixture_dir();
        let mut v = ShotViewer::new(theme(), &dir);
        v.apply_key(ShotKey::Record);
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("frame-capture"));
        assert!(v.status.contains("compositor"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_with_no_selection_says_so() {
        let dir = tempfile_dir("capture-empty");
        let mut v = ShotViewer::new(theme(), &dir);
        v.apply_key(ShotKey::Capture);
        assert!(v.status.contains("dracwm screenshot protocol"));
        assert!(v.status.contains("not yet implemented"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_dir_is_a_load_error_not_a_crash() {
        let dir = std::env::temp_dir().join("dracshot-gui-no-such-dir-xyz");
        let _ = fs::remove_dir_all(&dir);
        let (entries, skipped) = list_shots(&dir);
        assert!(entries.is_empty());
        assert_eq!(skipped, 0);
        let v = ShotViewer::new(theme(), &dir);
        assert!(v.load_error.is_some());
        assert_eq!(v.info_line(), "0 screenshots");
    }

    #[test]
    fn default_shots_dir_is_under_pictures() {
        let p = default_shots_dir();
        assert!(p.ends_with("Pictures/Screenshots"));
    }

    #[test]
    fn visible_text_shows_dims_size_and_modified() {
        let font = test_font();
        let dir = fixture_dir();
        let v = ShotViewer::new(theme(), &dir);
        let visible = v.visible_text(&font).join("\n");
        assert!(visible.contains("3 screenshots"));
        assert!(visible.contains("1920x1080"));
        assert!(visible.contains("800x600"));
        assert!(visible.contains("2023-11-14 22:16"));
        assert!(visible.contains("B"), "size column present");
        assert!(!visible.contains("notes.txt"), "skipped file never shown");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_draws_title_header_rows_and_footer() {
        let font = test_font();
        let dir = fixture_dir();
        let mut v = ShotViewer::new(theme(), &dir);
        v.apply_key(ShotKey::Down); // select row 1
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 1100, 116) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 3 * ROW_H) > 0);
        // Selected row 1 is field-filled with the accent tick.
        let row_y0 = LIST_Y0 + ROW_H;
        assert!(frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) > 1000);
        assert!(frame.count_in(accent, CONTENT_X, row_y0, CONTENT_X + 4, row_y0 + ROW_H) > 0);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
