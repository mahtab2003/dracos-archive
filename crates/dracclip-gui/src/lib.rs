//! `dracclip-gui` — the dracOS clipboard viewer, skeleton
//! (Phase 13 M6 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the clipboard window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: the history file is one entry per line,
//! tab-separated with the `dracnotify` backslash escaping
//! (`\\` → `\\\\`, tab → `\\t`, newline → `\\n`, CR → `\\r`).
//! `append` is the future producer's real write path (cap 50
//! entries, oldest evicted) and `clear` is a real model fn.
//! Copy needs the wl_data_device write path and Clear needs a
//! confirmation step first, so both keys are honestly-labelled
//! stubs in step 1 and write nothing.
//!
//! Deliberate omissions (design §8): rows show only the first
//! line of an entry (a multi-line paste never draws past its
//! row); times are UTC (the Phase 12 D5 tzdata debt). The live
//! xdg-shell client is M6 step 2.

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

/// Column x positions (px, from the left edge). The time column
/// starts 12 px in from the content edge so the selected row's
/// 4 px accent tick never covers the first glyph (the archive
/// manager's +12 rule).
pub const COL_TIME: i32 = 36;
pub const COL_TEXT: i32 = 140;
pub const COL_SOURCE: i32 = 1100;

/// Maximum entries kept in the history file (cap 50, oldest
/// evicted on append, so the file never grows unboundedly).
pub const MAX_ENTRIES: usize = 50;

/// One clipboard entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEntry {
    pub text: String,
    pub source: String,
    pub received_at: u64,
}

impl ClipEntry {
    pub fn new(text: &str, source: &str, received_at: u64) -> ClipEntry {
        ClipEntry {
            text: text.to_string(),
            source: source.to_string(),
            received_at,
        }
    }

    /// The first line of the text (a multi-line paste never draws
    /// past its row).
    pub fn first_line(&self) -> &str {
        self.text.lines().next().unwrap_or("")
    }
}

// ------------------------------------------------------------ escaping

/// Escape one text field for a tab-separated line (the
/// `dracnotify` convention).
pub fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescape one text field. A trailing lone backslash or an unknown
/// escape is an error — the line is malformed, not silently fixed.
pub fn unescape_field(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                return Err(format!("bad escape \\{other} in field"));
            }
            None => return Err("trailing backslash in field".to_string()),
        }
    }
    Ok(out)
}

/// Encode one entry as a history line (no trailing newline):
/// `received_at<TAB>source<TAB>text`.
pub fn encode_entry(e: &ClipEntry) -> String {
    format!(
        "{}\t{}\t{}",
        e.received_at,
        escape_field(&e.source),
        escape_field(&e.text)
    )
}

/// Decode one history line. Exactly 3 tab-separated fields; the
/// text fields are unescaped.
pub fn decode_entry(line: &str) -> Result<ClipEntry, String> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 3 {
        return Err(format!("entry has {} fields, expected 3", parts.len()));
    }
    let received_at: u64 = parts[0]
        .parse()
        .map_err(|_| format!("entry timestamp {:?} is not a number", parts[0]))?;
    Ok(ClipEntry {
        received_at,
        source: unescape_field(parts[1])?,
        text: unescape_field(parts[2])?,
    })
}

/// Format an epoch timestamp as `HH:MM:SS` (UTC — the Phase 12
/// D5 tzdata debt; no tzdata in the guest yet).
pub fn format_time_hms(epoch: u64) -> String {
    let secs_of_day = epoch % 86_400;
    let h = secs_of_day / 3600;
    let m = (secs_of_day % 3600) / 60;
    let s = secs_of_day % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Default history path: `~/.local/share/dracos/clipboard/history.tsv`.
pub fn default_history_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("dracos")
        .join("clipboard")
        .join("history.tsv")
}

/// Load the history file: `(entries, skipped)` — malformed lines
/// are skipped and counted, never fatal. A missing file is an
/// empty history, not an error.
pub fn load_history(path: &Path) -> (Vec<ClipEntry>, usize) {
    let Ok(content) = fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let mut entries = Vec::new();
    let mut skipped = 0;
    for line in content.lines() {
        if line.is_empty() {
            continue;
        }
        match decode_entry(line) {
            Ok(e) => entries.push(e),
            Err(_) => skipped += 1,
        }
    }
    (entries, skipped)
}

/// The on-disk clipboard history: one entry per line at `path`.
#[derive(Debug, Clone)]
pub struct ClipHistory {
    pub path: PathBuf,
    pub entries: Vec<ClipEntry>,
    /// Malformed lines skipped by the last load.
    pub skipped: usize,
}

impl ClipHistory {
    pub fn new(path: &Path) -> ClipHistory {
        ClipHistory {
            path: path.to_path_buf(),
            entries: Vec::new(),
            skipped: 0,
        }
    }

    /// Load (or reload) the history file into `entries`.
    pub fn load(&mut self) {
        let (entries, skipped) = load_history(&self.path);
        self.entries = entries;
        self.skipped = skipped;
    }

    /// Write the current entries back to the file (creating parent
    /// dirs as needed).
    pub fn save(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let mut out = String::new();
        for e in &self.entries {
            out.push_str(&encode_entry(e));
            out.push('\n');
        }
        fs::write(&self.path, out).map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    /// Append one entry (the future producer's write path): the
    /// oldest entries are evicted past the 50-entry cap, then the
    /// file is rewritten.
    pub fn append(&mut self, entry: ClipEntry) -> Result<(), String> {
        self.entries.push(entry);
        while self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.save()
    }

    /// Empty the history (the real model fn — the Clear key is a
    /// stub in step 1 and does NOT call this).
    pub fn clear(&mut self) -> Result<(), String> {
        self.entries.clear();
        self.skipped = 0;
        self.save()
    }
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Copy,
    Clear,
}

pub struct ClipViewer {
    pub history: ClipHistory,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub theme: Theme,
}

impl ClipViewer {
    pub fn new(theme: Theme, path: &Path) -> ClipViewer {
        let mut history = ClipHistory::new(path);
        history.load();
        ClipViewer {
            history,
            selected: 0,
            top: 0,
            status: String::new(),
            theme,
        }
    }

    pub fn entry_count(&self) -> usize {
        self.history.entries.len()
    }

    pub fn selected_entry(&self) -> Option<&ClipEntry> {
        self.history.entries.get(self.selected)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: ClipKey) {
        match key {
            ClipKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            ClipKey::Down => {
                if !self.history.entries.is_empty()
                    && self.selected + 1 < self.history.entries.len()
                {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            ClipKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            ClipKey::PageDown => {
                if !self.history.entries.is_empty() {
                    self.selected =
                        (self.selected + VISIBLE_ROWS).min(self.history.entries.len() - 1);
                    self.ensure_visible();
                }
            }
            ClipKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            ClipKey::End => {
                if !self.history.entries.is_empty() {
                    self.selected = self.history.entries.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stubs (design §9 M6c): Copy needs the
            // wl_data_device write path; Clear is destructive and
            // needs a confirmation step first. Both report honestly
            // and write nothing — the model `clear` is real but
            // only the (future) confirmation flow may call it.
            ClipKey::Copy => match self.selected_entry() {
                Some(e) => {
                    self.status = format!(
                        "Copy \"{}\" from {}: not yet implemented — needs the wl_data_device write path",
                        truncate_str(e.first_line(), 40),
                        e.source
                    );
                }
                None => self.status = "nothing to copy".to_string(),
            },
            ClipKey::Clear => {
                if self.history.entries.is_empty() {
                    self.status = "history already empty".to_string();
                } else {
                    self.status = format!(
                        "Clear {} entries: not yet implemented — needs a confirmation step first (history kept)",
                        self.history.entries.len()
                    );
                }
            }
        }
    }

    /// "`N` entries".
    pub fn info_line(&self) -> String {
        format!("{} entries", self.history.entries.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · c copy · x clear · Esc close · copy needs wl_data_device · clear needs confirmation"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, visible
    /// rows, status, footer). The row text is the first line of
    /// the entry, truncated to the column width — a multi-line
    /// paste shows only its first line, a very long entry ends
    /// with "…".
    pub fn visible_text(&self, font: &fontdue::Font) -> Vec<String> {
        let mut out = vec!["Clipboard".to_string(), self.info_line()];
        for row in 0..VISIBLE_ROWS {
            let Some(e) = self.history.entries.get(self.top + row) else {
                break;
            };
            out.push(format_time_hms(e.received_at));
            let shown = truncate_end(
                font,
                e.first_line(),
                18.0,
                (COL_SOURCE - COL_TEXT - 8) as f32,
            );
            out.push(shown);
            out.push(e.source.clone());
        }
        if !self.status.is_empty() {
            out.push(self.status.clone());
        }
        out.push(self.footer_line());
        out
    }
}

/// Truncate a string to `max_chars` characters (for status lines,
/// not pixel-truncated render text).
fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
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

pub fn render(viewer: &ClipViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &ClipViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        "Clipboard",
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
    draw_text(&mut frame, font, "TIME", 18.0, COL_TIME, HEADER_Y, muted);
    draw_text(&mut frame, font, "TEXT", 18.0, COL_TEXT, HEADER_Y, muted);
    draw_text(
        &mut frame, font, "SOURCE", 18.0, COL_SOURCE, HEADER_Y, muted,
    );

    // Entry rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(entry) = viewer.history.entries.get(idx) else {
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
        draw_text(
            &mut frame,
            font,
            &format_time_hms(entry.received_at),
            18.0,
            COL_TIME,
            baseline,
            muted,
        );
        let shown = truncate_end(
            font,
            entry.first_line(),
            18.0,
            (COL_SOURCE - COL_TEXT - 8) as f32,
        );
        draw_text(
            &mut frame, font, &shown, 18.0, COL_TEXT, baseline, row_colour,
        );
        let source = truncate_end(font, &entry.source, 18.0, (1256 - COL_SOURCE) as f32);
        draw_text(&mut frame, font, &source, 18.0, COL_SOURCE, baseline, muted);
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
            "dracclip-gui-test-{}-{}-{}",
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

    /// Fixture history: 3 entries (one multi-line, one >200
    /// chars, one from "dracwm") + one malformed line.
    fn fixture_history() -> (PathBuf, PathBuf) {
        let dir = tempfile_dir("history");
        let path = dir.join("history.tsv");
        let long = "word ".repeat(50); // 250 chars
        let mut content = String::new();
        content.push_str(&encode_entry(&ClipEntry::new(
            "hello clipboard\nsecond line\nthird line",
            "dracterm",
            1_700_000_000,
        )));
        content.push('\n');
        content.push_str(&encode_entry(&ClipEntry::new(
            &long,
            "dracedit-gui",
            1_700_000_100,
        )));
        content.push('\n');
        content.push_str(&encode_entry(&ClipEntry::new(
            "copied from the compositor",
            "dracwm",
            1_700_000_200,
        )));
        content.push('\n');
        content.push_str("not-a-number\tbad\tescape\\q\n");
        fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[test]
    fn load_reads_three_and_skips_the_malformed_line() {
        let (dir, path) = fixture_history();
        let (entries, skipped) = load_history(&path);
        assert_eq!(entries.len(), 3);
        assert_eq!(skipped, 1);
        assert_eq!(entries[0].source, "dracterm");
        assert_eq!(entries[2].source, "dracwm");
        assert_eq!(entries[0].received_at, 1_700_000_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_round_trips_a_body_with_tab_and_newline() {
        let dir = tempfile_dir("append");
        let path = dir.join("history.tsv");
        let mut h = ClipHistory::new(&path);
        h.append(ClipEntry::new("has\ttab\nand newline", "dracterm", 42))
            .unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\\t"), "raw tab must be escaped");
        assert!(raw.contains("\\n"), "raw newline must be escaped");
        assert_eq!(raw.lines().count(), 1, "one line per entry");
        let (entries, skipped) = load_history(&path);
        assert_eq!(skipped, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "has\ttab\nand newline");
        assert_eq!(entries[0].source, "dracterm");
        assert_eq!(entries[0].received_at, 42);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_evicts_the_oldest_at_fifty_one() {
        let dir = tempfile_dir("cap");
        let path = dir.join("history.tsv");
        let mut h = ClipHistory::new(&path);
        for i in 0..51 {
            h.append(ClipEntry::new(&format!("entry {i}"), "src", i))
                .unwrap();
        }
        assert_eq!(h.entries.len(), MAX_ENTRIES);
        assert_eq!(h.entries[0].text, "entry 1", "oldest evicted");
        assert_eq!(h.entries[49].text, "entry 50");
        let (reloaded, skipped) = load_history(&path);
        assert_eq!(skipped, 0);
        assert_eq!(reloaded.len(), MAX_ENTRIES);
        assert_eq!(reloaded[0].text, "entry 1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_empties_the_file() {
        let dir = tempfile_dir("clear");
        let path = dir.join("history.tsv");
        let mut h = ClipHistory::new(&path);
        h.append(ClipEntry::new("one", "src", 1)).unwrap();
        h.append(ClipEntry::new("two", "src", 2)).unwrap();
        assert_eq!(h.entries.len(), 2);
        h.clear().unwrap();
        assert!(h.entries.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        let (reloaded, _) = load_history(&path);
        assert!(reloaded.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn visible_text_truncates_the_long_entry() {
        let font = test_font();
        let (_dir, path) = fixture_history();
        let v = ClipViewer::new(theme(), &path);
        let visible = v.visible_text(&font).join("\n");
        // The 250-char entry is truncated with an ellipsis…
        assert!(visible.contains('…'), "long entry must be truncated");
        // …and the full 250-char body never appears.
        assert!(!visible.contains(&"word ".repeat(50)));
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn visible_text_shows_only_the_first_line_of_the_multiline_entry() {
        let font = test_font();
        let (_dir, path) = fixture_history();
        let v = ClipViewer::new(theme(), &path);
        let visible = v.visible_text(&font).join("\n");
        assert!(visible.contains("hello clipboard"));
        assert!(
            !visible.contains("second line"),
            "second line must never be drawn"
        );
        assert!(!visible.contains("third line"));
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn time_format_is_utc_hh_mm_ss() {
        assert_eq!(format_time_hms(0), "00:00:00");
        assert_eq!(format_time_hms(1_700_000_000), "22:13:20");
        assert_eq!(format_time_hms(86_400 + 3_661), "01:01:01");
    }

    #[test]
    fn decode_rejects_bad_escapes_and_wrong_field_counts() {
        assert!(decode_entry("1\tsrc\tbad\\q").is_err());
        assert!(decode_entry("1\tsrc").is_err());
        assert!(decode_entry("nope\tsrc\ttext").is_err());
        assert!(decode_entry("1\tsrc\ttext\\").is_err());
    }

    #[test]
    fn escape_round_trips_backslash_and_cr() {
        let e = ClipEntry::new("back\\slash\rcarriage", "src", 7);
        let decoded = decode_entry(&encode_entry(&e)).unwrap();
        assert_eq!(decoded, e);
    }

    #[test]
    fn missing_history_file_is_empty_not_an_error() {
        let (entries, skipped) = load_history(Path::new("/nonexistent-dracclip-history.tsv"));
        assert!(entries.is_empty());
        assert_eq!(skipped, 0);
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let (_dir, path) = fixture_history();
        let mut v = ClipViewer::new(theme(), &path);
        v.apply_key(ClipKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(ClipKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ClipKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ClipKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(ClipKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(ClipKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(ClipKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn copy_stub_names_the_entry_and_the_missing_path() {
        let (_dir, path) = fixture_history();
        let mut v = ClipViewer::new(theme(), &path);
        v.apply_key(ClipKey::Down);
        v.apply_key(ClipKey::Down); // the dracwm entry
        let before = fs::read_to_string(&path).unwrap();
        v.apply_key(ClipKey::Copy);
        assert!(v.status.contains("copied from the compositor"));
        assert!(v.status.contains("dracwm"));
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("wl_data_device"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            before,
            "Copy writes nothing"
        );
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn copy_with_no_selection_says_so() {
        let dir = tempfile_dir("copy-empty");
        let path = dir.join("history.tsv");
        let mut v = ClipViewer::new(theme(), &path);
        v.apply_key(ClipKey::Copy);
        assert_eq!(v.status, "nothing to copy");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_stub_names_the_count_and_writes_nothing() {
        let (_dir, path) = fixture_history();
        let mut v = ClipViewer::new(theme(), &path);
        let before = fs::read_to_string(&path).unwrap();
        v.apply_key(ClipKey::Clear);
        assert!(v.status.contains("Clear 3 entries"));
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("confirmation"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            before,
            "Clear writes nothing"
        );
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn default_history_path_is_under_home() {
        let p = default_history_path();
        assert!(p.ends_with(".local/share/dracos/clipboard/history.tsv"));
    }

    #[test]
    fn render_draws_title_header_rows_and_footer() {
        let font = test_font();
        let (_dir, path) = fixture_history();
        let mut v = ClipViewer::new(theme(), &path);
        v.apply_key(ClipKey::Down); // select row 1
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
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
        let _ = fs::remove_dir_all(&_dir);
    }
}
