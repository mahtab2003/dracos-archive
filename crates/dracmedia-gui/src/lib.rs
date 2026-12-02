//! `dracmedia-gui` — the dracOS media player, skeleton
//! (Phase 13 M6 step 1b).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the player window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL where a decoder exists in-tree (design D7):
//! WAV files are parsed by the in-tree RIFF reader below — no
//! decoder dependency — and the list shows their real channels,
//! sample rate, bits per sample and duration. Video files
//! (.mp4/.mkv/.webm) are listed and honestly labelled as not
//! implemented (D7); other audio (.mp3/.flac/.ogg) is listed
//! with "audio decode not implemented". A corrupt .wav is a row
//! carrying its parse error, never dropped (the dracnet-gui
//! broken-profile precedent). Play (`p`) and Stop (`s`) are
//! honestly-labelled stubs: there is no audio backend yet, so
//! the keys only report. The live xdg-shell client is M6 step 2.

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
pub const COL_FORMAT: i32 = 640;
pub const COL_DURATION: i32 = 820;
pub const COL_RATE: i32 = 960;

/// Reason shown for video files (design D7).
pub const VIDEO_NOT_IMPLEMENTED: &str = "video — not implemented (D7)";
/// Reason shown for audio formats with no in-tree decoder.
pub const AUDIO_NOT_IMPLEMENTED: &str = "audio decode not implemented";

// ------------------------------------------------------------ WAV decode

/// Decoded WAV header info: the `fmt ` chunk plus the sample
/// count and duration derived from the `data` chunk size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WavInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub samples: u64,
    pub duration_secs: f64,
}

fn read_u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parse a WAV file's RIFF header. Rejects non-RIFF files,
/// truncated headers, and non-PCM formats (format != 1 →
/// "unsupported format" — float/IEEE is not decoded).
pub fn parse_wav(bytes: &[u8]) -> Result<WavInfo, String> {
    if bytes.len() < 12 {
        return Err("truncated WAV header".to_string());
    }
    if &bytes[0..4] != b"RIFF" {
        return Err("not a RIFF file".to_string());
    }
    if &bytes[8..12] != b"WAVE" {
        return Err("not a WAVE file".to_string());
    }
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data_size: Option<u64> = None;
    let mut off = 12usize;
    while off < bytes.len() {
        if bytes.len() - off < 8 {
            return Err("truncated WAV chunk header".to_string());
        }
        let id = &bytes[off..off + 4];
        let size = read_u32_le(bytes, off + 4) as usize;
        let body = off + 8;
        if bytes.len() - body < size {
            return Err("truncated WAV chunk".to_string());
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err("truncated fmt chunk".to_string());
                }
                let format = read_u16_le(bytes, body);
                if format != 1 {
                    return Err(format!("unsupported format {format} (only PCM supported)"));
                }
                let channels = read_u16_le(bytes, body + 2);
                let sample_rate = read_u32_le(bytes, body + 4);
                let bits = read_u16_le(bytes, body + 14);
                fmt = Some((format, channels, sample_rate, bits));
            }
            b"data" => {
                data_size = Some(size as u64);
            }
            _ => {}
        }
        // Chunks are word-aligned: an odd size is followed by a
        // pad byte.
        off = body + size + (size & 1);
    }
    let Some((_format, channels, sample_rate, bits)) = fmt else {
        return Err("missing fmt chunk".to_string());
    };
    let Some(data_size) = data_size else {
        return Err("missing data chunk".to_string());
    };
    if channels == 0 || sample_rate == 0 {
        return Err("invalid WAV header (channels/sample rate is zero)".to_string());
    }
    if bits == 0 || bits % 8 != 0 {
        return Err(format!("unsupported bits per sample {bits}"));
    }
    let block_align = channels as u64 * (bits as u64 / 8);
    if block_align == 0 {
        return Err("invalid WAV header (block align is zero)".to_string());
    }
    let samples = data_size / block_align;
    Ok(WavInfo {
        channels,
        sample_rate,
        bits_per_sample: bits,
        samples,
        duration_secs: samples as f64 / sample_rate as f64,
    })
}

/// Build a minimal PCM WAV in memory: a 44-byte header plus
/// `samples` silent frames. Used by the lib tests and the
/// `--selftest` fixture — the fixture WAVs must be valid RIFF
/// files this parser accepts, so both sides share the writer.
pub fn build_wav(channels: u16, sample_rate: u32, bits_per_sample: u16, samples: u64) -> Vec<u8> {
    let block_align = channels as u32 * (bits_per_sample as u32 / 8);
    let data_len = samples as u32 * block_align;
    let byte_rate = sample_rate * block_align;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(44 + data_len as usize, 0);
    out
}

/// Format a duration as `1.00 s`.
pub fn format_duration(secs: f64) -> String {
    format!("{secs:.2} s")
}

// ------------------------------------------------------------ media list

/// What one row in the list is.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaKind {
    /// A decodable WAV with its real header info.
    Wav(WavInfo),
    /// A known extension with no in-tree decoder (video per
    /// D7, or audio without a decoder).
    Unsupported(&'static str),
    /// A `.wav` whose bytes failed to parse — the row carries
    /// the parse error, never dropped.
    Corrupt(String),
}

/// One media file in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaEntry {
    pub path: PathBuf,
    pub name: String,
    pub kind: MediaKind,
}

impl MediaEntry {
    /// The FORMAT column: the upper-case extension.
    pub fn format_label(&self) -> String {
        let ext = self
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        ext
    }

    /// The DURATION column: real duration for a WAV, "corrupt"
    /// for a broken WAV, "—" where there is nothing to play.
    pub fn duration_label(&self) -> String {
        match &self.kind {
            MediaKind::Wav(info) => format_duration(info.duration_secs),
            MediaKind::Corrupt(_) => "corrupt".to_string(),
            MediaKind::Unsupported(_) => "—".to_string(),
        }
    }

    /// The RATE column: real sample rate for a WAV; the honest
    /// reason for anything else (video D7, audio decode, or the
    /// corrupt file's parse error).
    pub fn rate_label(&self) -> String {
        match &self.kind {
            MediaKind::Wav(info) => format!("{} Hz", info.sample_rate),
            MediaKind::Unsupported(reason) => reason.to_string(),
            MediaKind::Corrupt(err) => err.clone(),
        }
    }
}

/// Classify one file by extension and, for `.wav`, parse it.
/// Returns `None` for extensions this player does not list.
fn classify(path: &Path) -> Option<MediaEntry> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())?;
    let kind = match ext.as_str() {
        "wav" => match fs::read(path) {
            Ok(bytes) => match parse_wav(&bytes) {
                Ok(info) => MediaKind::Wav(info),
                Err(e) => MediaKind::Corrupt(e),
            },
            Err(e) => MediaKind::Corrupt(format!("cannot read file: {e}")),
        },
        "mp4" | "mkv" | "webm" => MediaKind::Unsupported(VIDEO_NOT_IMPLEMENTED),
        "mp3" | "flac" | "ogg" => MediaKind::Unsupported(AUDIO_NOT_IMPLEMENTED),
        _ => return None,
    };
    Some(MediaEntry {
        path: path.to_path_buf(),
        name,
        kind,
    })
}

/// List the media files in one directory (sorted by name).
/// A directory that cannot be read is an empty list, not an
/// error — there is simply nothing to show.
pub fn list_media(dir: &Path) -> Vec<MediaEntry> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<MediaEntry> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| classify(&e.path()))
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// Default media directory: `~/Music`.
pub fn default_media_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    PathBuf::from(home).join("Music")
}

// ------------------------------------------------------------ viewer state

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Play,
    Stop,
}

pub struct MediaViewer {
    pub dir: PathBuf,
    pub entries: Vec<MediaEntry>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub theme: Theme,
}

impl MediaViewer {
    pub fn new(theme: Theme, dir: &Path) -> MediaViewer {
        MediaViewer {
            dir: dir.to_path_buf(),
            entries: list_media(dir),
            selected: 0,
            top: 0,
            status: String::new(),
            theme,
        }
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn selected_entry(&self) -> Option<&MediaEntry> {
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

    pub fn apply_key(&mut self, key: MediaKey) {
        match key {
            MediaKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            MediaKey::Down => {
                if !self.entries.is_empty() && self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            MediaKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            MediaKey::PageDown => {
                if !self.entries.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.entries.len() - 1);
                    self.ensure_visible();
                }
            }
            MediaKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            MediaKey::End => {
                if !self.entries.is_empty() {
                    self.selected = self.entries.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stubs (design §9 M6f): there is no
            // audio backend yet, so Play/Stop only report.
            // Play on a video row repeats the D7 label; Play on
            // a corrupt WAV repeats its parse error.
            MediaKey::Play => match self.selected_entry() {
                Some(e) => match &e.kind {
                    MediaKind::Wav(_) => {
                        self.status = format!(
                            "Play \"{}\": not yet implemented — no audio backend available",
                            e.name
                        );
                    }
                    MediaKind::Unsupported(reason) => {
                        self.status = format!("Play \"{}\": {reason}", e.name);
                    }
                    MediaKind::Corrupt(err) => {
                        self.status = format!("Play \"{}\": corrupt WAV — {err}", e.name);
                    }
                },
                None => self.status = "nothing to play".to_string(),
            },
            MediaKey::Stop => {
                self.status = "Stop: not yet implemented — no audio backend available".to_string();
            }
        }
    }

    /// "`N` media files".
    pub fn info_line(&self) -> String {
        format!("{} media files", self.entries.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · p play · s stop · Esc close · playback needs an audio backend · video not implemented (D7)"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, visible
    /// rows, status, footer).
    pub fn visible_text(&self, font: &fontdue::Font) -> Vec<String> {
        let mut out = vec!["Media Player".to_string(), self.info_line()];
        for row in 0..VISIBLE_ROWS {
            let Some(e) = self.entries.get(self.top + row) else {
                break;
            };
            let shown = truncate_end(font, &e.name, 18.0, (COL_FORMAT - COL_NAME - 8) as f32);
            out.push(shown);
            out.push(e.format_label());
            out.push(e.duration_label());
            let rate = truncate_end(font, &e.rate_label(), 18.0, (1256 - COL_RATE) as f32);
            out.push(rate);
        }
        if !self.status.is_empty() {
            out.push(self.status.clone());
        }
        out.push(self.footer_line());
        out
    }
}

// ------------------------------------------------------------ frame + render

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

pub fn render(viewer: &MediaViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &MediaViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        "Media Player",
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

    // Column header.
    draw_text(&mut frame, font, "NAME", 18.0, COL_NAME, HEADER_Y, muted);
    draw_text(
        &mut frame, font, "FORMAT", 18.0, COL_FORMAT, HEADER_Y, muted,
    );
    draw_text(
        &mut frame,
        font,
        "DURATION",
        18.0,
        COL_DURATION,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "RATE", 18.0, COL_RATE, HEADER_Y, muted);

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
        let shown = truncate_end(font, &entry.name, 18.0, (COL_FORMAT - COL_NAME - 8) as f32);
        draw_text(
            &mut frame, font, &shown, 18.0, COL_NAME, baseline, row_colour,
        );
        draw_text(
            &mut frame,
            font,
            &entry.format_label(),
            18.0,
            COL_FORMAT,
            baseline,
            muted,
        );
        draw_text(
            &mut frame,
            font,
            &entry.duration_label(),
            18.0,
            COL_DURATION,
            baseline,
            muted,
        );
        let rate = truncate_end(font, &entry.rate_label(), 18.0, (1256 - COL_RATE) as f32);
        draw_text(&mut frame, font, &rate, 18.0, COL_RATE, baseline, muted);
    }

    // Status line (last action) above the footer.
    if !viewer.status.is_empty() {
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
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracmedia-gui-test-{}-{}-{}",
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

    /// Fixture media dir: 2 WAVs (1 s mono 8000 Hz 16-bit;
    /// 2.5 s stereo 44100 Hz 16-bit) + 1 .mp4 + 1 corrupt .wav
    /// + 1 .txt (not media — must not be listed).
    fn fixture_dir() -> PathBuf {
        let dir = tempfile_dir("media");
        fs::write(dir.join("a-tone.wav"), build_wav(1, 8000, 16, 8000)).unwrap();
        fs::write(dir.join("b-song.wav"), build_wav(2, 44100, 16, 110_250)).unwrap();
        fs::write(dir.join("c-clip.mp4"), b"fake mp4 bytes").unwrap();
        let mut broken = build_wav(1, 8000, 16, 8000);
        broken.truncate(10);
        fs::write(dir.join("d-broken.wav"), broken).unwrap();
        fs::write(dir.join("e-notes.txt"), b"not media").unwrap();
        dir
    }

    #[test]
    fn parse_mono_one_second() {
        let info = parse_wav(&build_wav(1, 8000, 16, 8000)).unwrap();
        assert_eq!(info.channels, 1);
        assert_eq!(info.sample_rate, 8000);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.samples, 8000);
        assert!((info.duration_secs - 1.0).abs() < 1e-9);
    }

    #[test]
    fn parse_stereo_two_point_five_seconds() {
        let info = parse_wav(&build_wav(2, 44100, 16, 110_250)).unwrap();
        assert_eq!(info.channels, 2);
        assert_eq!(info.sample_rate, 44100);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.samples, 110_250);
        assert!((info.duration_secs - 2.5).abs() < 1e-9);
    }

    #[test]
    fn parse_rejects_non_pcm() {
        let mut bytes = build_wav(1, 8000, 16, 8000);
        // Patch the audio-format field (offset 20) to 3 (float).
        bytes[20] = 3;
        bytes[21] = 0;
        let err = parse_wav(&bytes).unwrap_err();
        assert!(err.contains("unsupported format"), "got: {err}");
    }

    #[test]
    fn parse_rejects_truncated_file() {
        let mut bytes = build_wav(1, 8000, 16, 8000);
        bytes.truncate(10);
        assert!(parse_wav(&bytes).is_err());
        let mut bytes = build_wav(1, 8000, 16, 8000);
        bytes.truncate(30); // header cut inside the fmt chunk
        assert!(parse_wav(&bytes).is_err());
    }

    #[test]
    fn parse_rejects_non_riff() {
        assert!(parse_wav(b"NOPE........").is_err());
        assert!(parse_wav(b"RIFXxxxxWAVE").is_err());
        assert!(parse_wav(b"RIFFxxxxNOPE").is_err());
    }

    #[test]
    fn parse_rejects_missing_data_chunk() {
        // RIFF header + fmt chunk only, no data chunk.
        let mut bytes = build_wav(1, 8000, 16, 8000);
        bytes.truncate(36);
        let err = parse_wav(&bytes).unwrap_err();
        assert!(err.contains("missing data chunk"), "got: {err}");
    }

    #[test]
    fn list_finds_wavs_and_labels_the_video_row() {
        let dir = fixture_dir();
        let entries = list_media(&dir);
        assert_eq!(
            entries.len(),
            4,
            "2 WAVs + mp4 + corrupt WAV; .txt excluded"
        );
        assert_eq!(entries[0].name, "a-tone.wav");
        assert_eq!(entries[1].name, "b-song.wav");
        assert_eq!(entries[2].name, "c-clip.mp4");
        assert_eq!(entries[3].name, "d-broken.wav");
        assert!(matches!(entries[0].kind, MediaKind::Wav(_)));
        assert_eq!(
            entries[2].kind,
            MediaKind::Unsupported(VIDEO_NOT_IMPLEMENTED)
        );
        assert_eq!(entries[2].format_label(), "MP4");
        assert_eq!(entries[2].duration_label(), "—");
        assert!(entries[2].rate_label().contains("video"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_wav_row_carries_its_error() {
        let dir = fixture_dir();
        let entries = list_media(&dir);
        let broken = &entries[3];
        match &broken.kind {
            MediaKind::Corrupt(err) => {
                assert!(!err.is_empty());
                assert_eq!(broken.duration_label(), "corrupt");
                assert_eq!(broken.rate_label(), *err);
            }
            other => panic!("expected Corrupt, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_audio_is_labelled() {
        let dir = tempfile_dir("audio");
        fs::write(dir.join("song.mp3"), b"fake mp3").unwrap();
        fs::write(dir.join("song.flac"), b"fake flac").unwrap();
        let entries = list_media(&dir);
        assert_eq!(entries.len(), 2);
        for e in &entries {
            assert_eq!(e.kind, MediaKind::Unsupported(AUDIO_NOT_IMPLEMENTED));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_dir_is_empty_not_an_error() {
        let entries = list_media(Path::new("/nonexistent-dracmedia-dir"));
        assert!(entries.is_empty());
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let dir = fixture_dir();
        let mut v = MediaViewer::new(theme(), &dir);
        v.apply_key(MediaKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(MediaKey::Down);
        v.apply_key(MediaKey::Down);
        assert_eq!(v.selected, 3);
        v.apply_key(MediaKey::Down);
        assert_eq!(v.selected, 3);
        v.apply_key(MediaKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(MediaKey::End);
        assert_eq!(v.selected, 3);
        v.apply_key(MediaKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(MediaKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn play_stub_names_the_missing_audio_backend() {
        let dir = fixture_dir();
        let mut v = MediaViewer::new(theme(), &dir);
        v.apply_key(MediaKey::Play); // row 0: a real WAV
        assert!(v.status.contains("a-tone.wav"));
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("audio backend"), "got: {}", v.status);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_stub_names_the_missing_audio_backend() {
        let dir = fixture_dir();
        let mut v = MediaViewer::new(theme(), &dir);
        v.apply_key(MediaKey::Stop);
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("audio backend"), "got: {}", v.status);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn play_on_video_repeats_the_d7_label() {
        let dir = fixture_dir();
        let mut v = MediaViewer::new(theme(), &dir);
        v.apply_key(MediaKey::Down);
        v.apply_key(MediaKey::Down); // row 2: the .mp4
        v.apply_key(MediaKey::Play);
        assert!(
            v.status.contains("video — not implemented (D7)"),
            "got: {}",
            v.status
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_duration_two_decimals() {
        assert_eq!(format_duration(1.0), "1.00 s");
        assert_eq!(format_duration(2.5), "2.50 s");
        assert_eq!(format_duration(0.0), "0.00 s");
    }

    #[test]
    fn render_draws_title_header_rows_and_footer() {
        let font = test_font();
        let dir = fixture_dir();
        let mut v = MediaViewer::new(theme(), &dir);
        v.apply_key(MediaKey::Down); // select row 1
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 4 * ROW_H) > 0);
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

    #[test]
    fn visible_text_shows_real_wav_figures_and_the_video_label() {
        let font = test_font();
        let dir = fixture_dir();
        let v = MediaViewer::new(theme(), &dir);
        let visible = v.visible_text(&font).join("\n");
        assert!(visible.contains("Media Player"));
        assert!(visible.contains("4 media files"));
        assert!(visible.contains("1.00 s"));
        assert!(visible.contains("2.50 s"));
        assert!(visible.contains("8000 Hz"));
        assert!(visible.contains("44100 Hz"));
        assert!(visible.contains("video — not implemented (D7)"));
        assert!(visible.contains("corrupt"));
        assert!(visible.contains("video not implemented (D7)"));
        let _ = fs::remove_dir_all(&dir);
    }
}
