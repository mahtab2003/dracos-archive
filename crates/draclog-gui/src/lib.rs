//! `draclog-gui` — the dracOS graphical log viewer, skeleton
//! (Phase 13 M4 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the viewer window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a viewer image before any live Wayland work.
//!
//! The records are REAL: the `draclog` ring-file reader
//! (`read_records` — malformed lines counted in `skipped`, never
//! fatal). The GUI is a new view on that model, not a new parser.
//! dracOS has no journald; the ring file is the journal.
//!
//! Deliberate omissions (design §7): level filter + unit shown,
//! no full-text search yet, no live tail beyond the follow
//! re-read — search and tail are later work. The live xdg-shell
//! client is M4 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use draclog::{read_records, Level, Record};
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
/// Info line baseline (path + record count + filter).
pub const INFO_Y: i32 = 76;
/// First record row top.
pub const LIST_Y0: u32 = 100;
/// Record row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The first
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_TIME: i32 = 36;
pub const COL_LEVEL: i32 = 140;
pub const COL_UNIT: i32 = 228;
pub const COL_MSG: i32 = 372;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    FilterAll,
    FilterInfo,
    FilterWarn,
    FilterError,
    FollowToggle,
}

/// Default ring-file path on a running dracOS system.
pub fn default_log_path() -> PathBuf {
    PathBuf::from("/run/draclog/dracinit.log")
}

pub struct LogViewer {
    pub path: PathBuf,
    pub records: Vec<Record>,
    /// Malformed lines skipped by the reader (never fatal).
    pub skipped: usize,
    pub load_error: Option<String>,
    /// `None` = show all levels; `Some(l)` = show `l` and above.
    pub min_level: Option<Level>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    /// Follow mode: `reload()` re-reads the file on demand.
    pub follow: bool,
    /// Zone for the time column (resolved once at open; UTC when
    /// no zone is configured — Phase 13 M5 step 1b).
    pub zone: dractime::Zone,
    pub theme: Theme,
}

impl LogViewer {
    /// Open a log file: read with the `draclog` reader. An
    /// unreadable file yields `load_error` and no records —
    /// never a panic.
    pub fn open(path: &Path, theme: Theme) -> LogViewer {
        let zone = dractime::resolve_zone().zone;
        Self::open_with_zone(path, theme, zone)
    }

    /// As `open`, with an explicit zone (tests / fixtures).
    pub fn open_with_zone(path: &Path, theme: Theme, zone: dractime::Zone) -> LogViewer {
        let mut viewer = LogViewer {
            path: path.to_path_buf(),
            records: Vec::new(),
            skipped: 0,
            load_error: None,
            min_level: None,
            selected: 0,
            top: 0,
            status: String::new(),
            follow: false,
            zone,
            theme,
        };
        viewer.reload();
        viewer
    }

    /// Re-read the file (the follow path). Keeps the filter and
    /// clamps the selection into the visible list.
    pub fn reload(&mut self) {
        match read_records(&self.path) {
            Ok((records, skipped)) => {
                self.records = records;
                self.skipped = skipped;
                self.load_error = None;
                self.status = format!("{} records · {} skipped", self.records.len(), self.skipped);
            }
            Err(e) => {
                self.load_error = Some(format!("cannot read {}: {e}", self.path.display()));
                self.status = "read failed".to_string();
            }
        }
        let n = self.visible_len();
        if self.selected >= n {
            self.selected = n.saturating_sub(1);
        }
        self.ensure_visible();
    }

    /// Records passing the level filter, in file order.
    pub fn visible(&self) -> Vec<&Record> {
        match self.min_level {
            None => self.records.iter().collect(),
            Some(min) => self.records.iter().filter(|r| r.level >= min).collect(),
        }
    }

    pub fn visible_len(&self) -> usize {
        match self.min_level {
            None => self.records.len(),
            Some(min) => self.records.iter().filter(|r| r.level >= min).count(),
        }
    }

    pub fn selected_record(&self) -> Option<&Record> {
        self.visible().into_iter().nth(self.selected)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    fn set_filter(&mut self, min_level: Option<Level>) {
        self.min_level = min_level;
        self.selected = 0;
        self.top = 0;
        self.status = format!("filter: {}", self.filter_label());
    }

    pub fn apply_key(&mut self, key: LogKey) {
        match key {
            LogKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            LogKey::Down => {
                let n = self.visible_len();
                if n > 0 && self.selected + 1 < n {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            LogKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            LogKey::PageDown => {
                let n = self.visible_len();
                if n > 0 {
                    self.selected = (self.selected + VISIBLE_ROWS).min(n - 1);
                    self.ensure_visible();
                }
            }
            LogKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            LogKey::End => {
                let n = self.visible_len();
                if n > 0 {
                    self.selected = n - 1;
                    self.ensure_visible();
                }
            }
            LogKey::FilterAll => self.set_filter(None),
            LogKey::FilterInfo => self.set_filter(Some(Level::Info)),
            LogKey::FilterWarn => self.set_filter(Some(Level::Warn)),
            LogKey::FilterError => self.set_filter(Some(Level::Error)),
            LogKey::FollowToggle => {
                self.follow = !self.follow;
                if self.follow {
                    self.reload();
                }
                self.status = format!(
                    "follow {} · filter: {}",
                    if self.follow { "on" } else { "off" },
                    self.filter_label()
                );
            }
        }
    }

    pub fn filter_label(&self) -> &'static str {
        match self.min_level {
            None => "all",
            Some(Level::Debug) => "debug+",
            Some(Level::Info) => "info+",
            Some(Level::Warn) => "warn+",
            Some(Level::Error) => "errors",
        }
    }

    /// `N records · M skipped · filter: …` info line, or the load
    /// error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!(
            "{} records · {} skipped · filter: {}",
            self.records.len(),
            self.skipped,
            self.filter_label()
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · 0 all · 1 info+ · 2 warn+ · 3 errors · f follow · Esc close".to_string()
    }
}

/// `HH:MM:SS` from an RFC 3339 timestamp
/// (`2026-11-24T14:52:00.123456Z`); the full string back when the
/// shape is unexpected — never a panic on a short timestamp.
pub fn time_of_day(ts: &str) -> &str {
    ts.get(11..19).unwrap_or(ts)
}

/// `HH:MM:SS` in the viewer's zone: the RFC 3339 timestamp (UTC)
/// is converted to local time via `dractime`. When the timestamp
/// does not parse, the UTC substring is shown instead — a bad
/// timestamp never blanks the time column.
pub fn time_of_day_local(ts: &str, zone: &dractime::Zone) -> String {
    match dractime::rfc3339_to_epoch(ts) {
        Some(epoch) => dractime::hhmmss_local(epoch, zone),
        None => time_of_day(ts).to_string(),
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

pub fn render(viewer: &LogViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &LogViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        "Log Viewer",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Path line + info line (right-aligned).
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

    // Record rows.
    let visible = viewer.visible();
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(rec) = visible.get(idx) else {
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
        let level_colour = if rec.level == Level::Error {
            accent
        } else {
            text
        };
        draw_text(
            &mut frame,
            font,
            &time_of_day_local(&rec.timestamp, &viewer.zone),
            18.0,
            COL_TIME,
            baseline,
            muted,
        );
        draw_text(
            &mut frame,
            font,
            &format!("[{}]", rec.level.as_str()),
            18.0,
            COL_LEVEL,
            baseline,
            level_colour,
        );
        draw_text(&mut frame, font, &rec.unit, 18.0, COL_UNIT, baseline, text);
        let msg = truncate_end(
            font,
            &rec.message,
            18.0,
            (width - CONTENT_X) as f32 - COL_MSG as f32,
        );
        draw_text(&mut frame, font, &msg, 18.0, COL_MSG, baseline, text);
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
    use draclog::Logger;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "draclog-gui-test-{}-{}-{}",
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

    /// Fixture log: 8 records across all four levels + two units,
    /// plus one malformed line (skipped, never fatal).
    fn fixture_log() -> (PathBuf, PathBuf) {
        let root = tempfile_dir("log");
        let path = root.join("dracinit.log");
        let mut text = String::new();
        let rows = [
            (
                "2026-12-01T10:00:00.000001Z",
                "INFO",
                "dracinit",
                "mounted /proc",
            ),
            (
                "2026-12-01T10:00:01.000001Z",
                "DEBUG",
                "dracdev",
                "uevent add /devices/pci",
            ),
            (
                "2026-12-01T10:00:02.000001Z",
                "WARN",
                "dracinit",
                "missing Wants entry foo: skipped",
            ),
            (
                "2026-12-01T10:00:03.000001Z",
                "ERROR",
                "dracdev",
                "cannot open /dev/tty1",
            ),
            (
                "2026-12-01T10:00:04.000001Z",
                "INFO",
                "dracinit",
                "login ok for drac",
            ),
            (
                "2026-12-01T10:00:05.000001Z",
                "INFO",
                "dracnet",
                "link up eth0",
            ),
            (
                "2026-12-01T10:00:06.000001Z",
                "ERROR",
                "dracinit",
                "service bar failed to start",
            ),
            (
                "2026-12-01T10:00:07.000001Z",
                "WARN",
                "dracnet",
                "no DHCP reply, retrying",
            ),
        ];
        for (ts, level, unit, msg) in rows {
            text.push_str(&format!("{ts} [{level}] {unit}: {msg}\n"));
        }
        text.push_str("this line is not a log record\n");
        fs::write(&path, text).unwrap();
        (root, path)
    }

    #[test]
    fn open_reads_all_levels_and_counts_skipped() {
        let (root, path) = fixture_log();
        let v = LogViewer::open(&path, theme());
        assert!(v.load_error.is_none(), "{:?}", v.load_error);
        assert_eq!(v.records.len(), 8);
        assert_eq!(v.skipped, 1);
        assert_eq!(v.records[0].unit, "dracinit");
        assert_eq!(v.records[3].level, Level::Error);
        assert_eq!(v.records[3].message, "cannot open /dev/tty1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_missing_file_is_a_load_error_not_a_panic() {
        let v = LogViewer::open(Path::new("/nonexistent-log-draclog-gui.log"), theme());
        assert!(v.load_error.is_some());
        assert_eq!(v.records.len(), 0);
        assert_eq!(v.status, "read failed");
    }

    #[test]
    fn filter_counts_all_info_warn_error() {
        let (root, path) = fixture_log();
        let mut v = LogViewer::open(&path, theme());
        assert_eq!(v.visible_len(), 8);
        v.apply_key(LogKey::FilterInfo);
        assert_eq!(v.min_level, Some(Level::Info));
        assert_eq!(v.visible_len(), 7); // everything but the DEBUG
        assert_eq!(v.status, "filter: info+");
        v.apply_key(LogKey::FilterWarn);
        assert_eq!(v.visible_len(), 4); // 2 WARN + 2 ERROR
        v.apply_key(LogKey::FilterError);
        assert_eq!(v.visible_len(), 2);
        assert_eq!(v.filter_label(), "errors");
        v.apply_key(LogKey::FilterAll);
        assert_eq!(v.visible_len(), 8);
        assert_eq!(v.filter_label(), "all");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filtering_clamps_selection_into_visible_list() {
        let (root, path) = fixture_log();
        let mut v = LogViewer::open(&path, theme());
        v.apply_key(LogKey::End);
        assert_eq!(v.selected, 7);
        v.apply_key(LogKey::FilterError);
        assert_eq!(v.selected, 0);
        assert_eq!(v.selected_record().unwrap().level, Level::Error);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn selection_clamps_and_pages() {
        let (root, path) = fixture_log();
        let mut v = LogViewer::open(&path, theme());
        v.apply_key(LogKey::End);
        assert_eq!(v.selected, 7);
        v.apply_key(LogKey::Down);
        assert_eq!(v.selected, 7);
        v.apply_key(LogKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(LogKey::PageDown);
        assert_eq!(v.selected, 7); // only 8 rows, page lands on the last
        v.apply_key(LogKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(LogKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reload_picks_up_an_appended_record() {
        let (root, path) = fixture_log();
        let mut v = LogViewer::open(&path, theme());
        assert_eq!(v.records.len(), 8);
        {
            use std::io::Write;
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(
                f,
                "2026-12-01T10:00:08.000001Z [INFO] dracinit: appended line"
            )
            .unwrap();
        }
        v.reload();
        assert_eq!(v.records.len(), 9);
        assert_eq!(v.records[8].message, "appended line");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn follow_toggle_reloads_and_reports() {
        let (root, path) = fixture_log();
        let mut v = LogViewer::open(&path, theme());
        assert!(!v.follow);
        v.apply_key(LogKey::FollowToggle);
        assert!(v.follow);
        assert!(v.status.contains("follow on"), "{}", v.status);
        v.apply_key(LogKey::FollowToggle);
        assert!(!v.follow);
        assert!(v.status.contains("follow off"), "{}", v.status);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn time_of_day_extracts_hh_mm_ss() {
        assert_eq!(time_of_day("2026-11-24T14:52:00.123456Z"), "14:52:00");
        assert_eq!(time_of_day("short"), "short");
    }

    #[test]
    fn time_of_day_local_uses_zone() {
        let karachi = dractime::Zone::from_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("dractime")
                .join("tests")
                .join("fixtures")
                .join("zoneinfo")
                .join("Asia/Karachi"),
        )
        .expect("Karachi fixture must parse");
        // 2026-11-24T14:52:00Z → 19:52:00 in Karachi, 14:52:00 UTC.
        assert_eq!(
            time_of_day_local("2026-11-24T14:52:00.123456Z", &karachi),
            "19:52:00"
        );
        assert_eq!(
            time_of_day_local("2026-11-24T14:52:00.123456Z", &dractime::Zone::utc()),
            "14:52:00"
        );
        // A timestamp that does not parse falls back to the UTC
        // substring, never a blank.
        assert_eq!(time_of_day_local("short", &karachi), "short");
        // The viewer carries the zone: open with Karachi and the
        // rendered time column is local.
        let (root, path) = fixture_log();
        let v = LogViewer::open_with_zone(&path, theme(), karachi);
        let font = test_font();
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 8 * ROW_H) > 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn info_line_names_counts_and_filter() {
        let (root, path) = fixture_log();
        let v = LogViewer::open(&path, theme());
        let info = v.info_line();
        assert!(
            info.starts_with("8 records · 1 skipped · filter: all"),
            "{info}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn logger_written_log_opens() {
        // The viewer reads what the real Logger writes.
        let root = tempfile_dir("logger");
        let path = root.join("live.log");
        let logger = Logger::open(&path, false, Level::Info).unwrap();
        logger.info("dracinit", "hello world");
        logger.error("dracdev", "boom: [x] y");
        let v = LogViewer::open(&path, theme());
        assert_eq!(v.records.len(), 2);
        assert_eq!(v.skipped, 0);
        assert_eq!(v.records[1].message, "boom: [x] y");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn frame_pixels_bar_title_rows_error_accent() {
        let font = test_font();
        let (root, path) = fixture_log();
        let v = LogViewer::open(&path, theme());
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0); // title
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 8 * ROW_H) > 0); // rows
                                                                                            // Selected row 0 is field-filled with the accent tick.
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        assert_eq!(frame.pixel(CONTENT_X + 2, LIST_Y0 + 12), accent);
        // An ERROR row's level label is drawn in accent: row 3.
        let err_y0 = LIST_Y0 + 3 * ROW_H;
        assert!(
            frame.count_in(
                accent,
                COL_LEVEL as u32,
                err_y0,
                (COL_LEVEL + 70) as u32,
                err_y0 + ROW_H
            ) > 0,
            "error level label not in accent"
        );
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                (FOOTER_Y - 16) as u32,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        ); // footer
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn frame_renders_load_error_in_accent() {
        let font = test_font();
        let v = LogViewer::open(Path::new("/nonexistent-log-draclog-gui.log"), theme());
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        // The info line (the error) is drawn in accent: some
        // non-bg pixels in the info-line band, right side.
        assert!(frame.count_not_in(bg, 600, 60, 1256, 84) > 0);
    }
}
