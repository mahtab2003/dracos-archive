//! `dracbackup-gui` — the dracOS graphical backup tool, skeleton
//! (Phase 13 M5 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the tool window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: snapshot rows come from the `dracdisk`
//! snapshot model (`snapshot_list` on a btrfs directory —
//! `SubvolInfo` rows, snapshots only). The GUI is a new view on
//! that model, not a new reader.
//!
//! Deliberate omissions (design §8): restore, delete and
//! create are honestly-labelled stubs until the privileged path
//! (D6) is proven for them — restore is destructive, so even
//! the future implementation needs a confirmation step first.
//! The live xdg-shell client is M5 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dracdisk::snapshot::{snapshot_list, uuid_string, SubvolInfo};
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
/// Info line baseline (snapshot counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First snapshot row top.
pub const LIST_Y0: u32 = 120;
/// Snapshot row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The snapshot
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_SNAPSHOT: i32 = 36;
pub const COL_GENERATION: i32 = 460;
pub const COL_READONLY: i32 = 660;
pub const COL_UUID: i32 = 860;

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Restore,
    Delete,
    Create,
}

/// One snapshot row: a btrfs snapshot (`SubvolInfo` with
/// `is_snapshot`), rendered by name + generation + flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub name: String,
    pub generation: u64,
    pub readonly: bool,
    /// First 8 hex chars of the snapshot UUID.
    pub uuid_short: String,
}

impl SnapshotRow {
    pub fn from_info(info: &SubvolInfo) -> SnapshotRow {
        SnapshotRow {
            name: info.name.clone(),
            generation: info.generation,
            readonly: info.readonly,
            uuid_short: uuid_string(&info.uuid).chars().take(8).collect(),
        }
    }
}

pub struct BackupViewer {
    pub snapshots: Vec<SubvolInfo>,
    pub rows: Vec<SnapshotRow>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
    /// Remembered for the live path (the snapshots dir).
    pub dir: Option<PathBuf>,
}

impl BackupViewer {
    pub fn new(theme: Theme) -> BackupViewer {
        BackupViewer {
            snapshots: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            top: 0,
            status: String::new(),
            load_error: None,
            theme,
            dir: None,
        }
    }

    /// Take snapshot rows directly (fixtures + tests). Only
    /// `is_snapshot` subvolumes become rows; a plain subvolume
    /// in the same dir is excluded, never shown.
    pub fn set_snapshots(&mut self, snapshots: Vec<SubvolInfo>) {
        self.snapshots = snapshots;
        self.rebuild_rows();
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
        self.ensure_visible();
        self.status = format!("{} snapshots", self.rows.len());
    }

    /// Load snapshots from `dir` via the real `snapshot_list`.
    /// A non-btrfs dir is a shown error, never a panic.
    pub fn load(&mut self, dir: &Path) {
        self.dir = Some(dir.to_path_buf());
        match snapshot_list(dir) {
            Ok(infos) => {
                self.load_error = None;
                self.set_snapshots(infos);
            }
            Err(e) => {
                self.snapshots = Vec::new();
                self.rows = Vec::new();
                self.load_error = Some(e);
                self.status = "load failed".to_string();
                self.selected = 0;
                self.top = 0;
            }
        }
    }

    fn rebuild_rows(&mut self) {
        let mut rows: Vec<SnapshotRow> = self
            .snapshots
            .iter()
            .filter(|s| s.is_snapshot)
            .map(SnapshotRow::from_info)
            .collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        self.rows = rows;
    }

    pub fn selected_row(&self) -> Option<&SnapshotRow> {
        self.rows.get(self.selected)
    }

    pub fn snapshot_count(&self) -> usize {
        self.rows.len()
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: BackupKey) {
        match key {
            BackupKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            BackupKey::Down => {
                if !self.rows.is_empty() && self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            BackupKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            BackupKey::PageDown => {
                if !self.rows.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.rows.len() - 1);
                    self.ensure_visible();
                }
            }
            BackupKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            BackupKey::End => {
                if !self.rows.is_empty() {
                    self.selected = self.rows.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stubs (design D6): no privileged path
            // is proven for these yet, so the keys report
            // honestly and write nothing.
            BackupKey::Restore => match self.selected_row() {
                Some(row) => {
                    self.status = format!(
                        "Restore {}: not yet implemented — needs the privileged path (dracdisk snapshot rollback as root) + confirmation",
                        row.name
                    );
                }
                None => self.status = "no snapshot selected".to_string(),
            },
            BackupKey::Delete => match self.selected_row() {
                Some(row) => {
                    self.status = format!(
                        "Delete {}: not yet implemented — needs the privileged path (dracdisk snapshot delete as root)",
                        row.name
                    );
                }
                None => self.status = "no snapshot selected".to_string(),
            },
            BackupKey::Create => {
                self.status =
                    "Create snapshot: not yet implemented — needs the privileged path (dracdisk snapshot create as root)"
                        .to_string();
            }
        }
    }

    /// "`N` snapshots", or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!("{} snapshots", self.rows.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · r restore · d delete · c create · Esc close · restore/delete/create: not yet implemented (needs the privileged path)"
            .to_string()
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

pub fn render(viewer: &BackupViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &BackupViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        "Backup",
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
        if viewer.load_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Column header.
    draw_text(
        &mut frame,
        font,
        "SNAPSHOT",
        18.0,
        COL_SNAPSHOT,
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "GENERATION",
        18.0,
        COL_GENERATION,
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "READ-ONLY",
        18.0,
        COL_READONLY,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "UUID", 18.0, COL_UUID, HEADER_Y, muted);

    // Snapshot rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(srow) = viewer.rows.get(idx) else {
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
        let name = truncate_end(
            font,
            &srow.name,
            18.0,
            (COL_GENERATION - COL_SNAPSHOT - 8) as f32,
        );
        draw_text(
            &mut frame,
            font,
            &name,
            18.0,
            COL_SNAPSHOT,
            baseline,
            if idx == viewer.selected { accent } else { text },
        );
        draw_text(
            &mut frame,
            font,
            &srow.generation.to_string(),
            18.0,
            COL_GENERATION,
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            if srow.readonly { "yes" } else { "no" },
            18.0,
            COL_READONLY,
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &srow.uuid_short,
            18.0,
            COL_UUID,
            baseline,
            muted,
        );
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
            "dracbackup-gui-test-{}-{}-{}",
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

    fn info(
        name: &str,
        generation: u64,
        readonly: bool,
        is_snapshot: bool,
        uuid0: u8,
    ) -> SubvolInfo {
        let mut uuid = [0u8; 16];
        uuid[0] = uuid0;
        SubvolInfo {
            treeid: generation,
            name: name.to_string(),
            parent_id: 5,
            generation,
            readonly,
            is_snapshot,
            uuid,
            parent_uuid: [0; 16],
        }
    }

    fn fixture() -> Vec<SubvolInfo> {
        vec![
            info("@2026-12-01", 43, true, true, 0xab),
            info("@2026-11-30", 42, true, true, 0xcd),
            info("@root-backup", 44, false, true, 0xef),
            // A plain subvolume in the same dir — excluded.
            info("@root", 5, false, false, 0x01),
        ]
    }

    #[test]
    fn rows_are_snapshots_only_sorted_by_name() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        assert_eq!(v.snapshot_count(), 3);
        assert_eq!(v.rows[0].name, "@2026-11-30");
        assert_eq!(v.rows[1].name, "@2026-12-01");
        assert_eq!(v.rows[2].name, "@root-backup");
        assert!(v.rows.iter().all(|r| r.name != "@root"));
    }

    #[test]
    fn row_fields_come_from_the_subvolume() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        let row = &v.rows[1];
        assert_eq!(row.generation, 43);
        assert!(row.readonly);
        assert_eq!(row.uuid_short, "ab000000");
    }

    #[test]
    fn readonly_flag_renders_yes_and_no() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        assert!(v.rows[0].readonly);
        assert!(!v.rows[2].readonly);
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        v.apply_key(BackupKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(BackupKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(BackupKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(BackupKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(BackupKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(BackupKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(BackupKey::Up);
        assert_eq!(v.selected, 0);
    }

    #[test]
    fn restore_stub_names_the_snapshot_and_the_privileged_path() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        v.apply_key(BackupKey::Down);
        assert_eq!(v.selected_row().unwrap().name, "@2026-12-01");
        v.apply_key(BackupKey::Restore);
        assert!(v
            .status
            .contains("Restore @2026-12-01: not yet implemented"));
        assert!(v.status.contains("dracdisk snapshot rollback as root"));
        assert!(v.status.contains("confirmation"));
    }

    #[test]
    fn delete_stub_names_the_snapshot() {
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        v.apply_key(BackupKey::Delete);
        assert!(v.status.contains("Delete @2026-11-30: not yet implemented"));
        assert!(v.status.contains("dracdisk snapshot delete as root"));
    }

    #[test]
    fn create_stub_names_the_privileged_path() {
        let mut v = BackupViewer::new(theme());
        v.apply_key(BackupKey::Create);
        assert!(v.status.contains("Create snapshot: not yet implemented"));
        assert!(v.status.contains("dracdisk snapshot create as root"));
    }

    #[test]
    fn stubs_with_no_selection_say_so() {
        let mut v = BackupViewer::new(theme());
        v.apply_key(BackupKey::Restore);
        assert_eq!(v.status, "no snapshot selected");
        v.apply_key(BackupKey::Delete);
        assert_eq!(v.status, "no snapshot selected");
    }

    #[test]
    fn load_on_a_non_btrfs_dir_errors_honestly() {
        let dir = tempfile_dir("notbtrfs");
        let mut v = BackupViewer::new(theme());
        v.load(&dir);
        assert!(v.load_error.is_some());
        assert!(v.rows.is_empty());
        // The model reports a non-btrfs dir honestly (the exact
        // wording depends on the filesystem: "not a btrfs
        // filesystem" on ext, "not a btrfs subvolume (ENOTTY)"
        // from the ioctl path).
        assert!(v.info_line().contains("not a btrfs"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_line_counts_snapshots() {
        let mut v = BackupViewer::new(theme());
        assert_eq!(v.info_line(), "0 snapshots");
        v.set_snapshots(fixture());
        assert_eq!(v.info_line(), "3 snapshots");
    }

    #[test]
    fn empty_snapshot_list_renders_cleanly() {
        let font = test_font();
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(Vec::new());
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
    }

    #[test]
    fn render_draws_title_header_rows_and_footer() {
        let font = test_font();
        let mut v = BackupViewer::new(theme());
        v.set_snapshots(fixture());
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 3 * ROW_H) > 0);
        // Selected row 0 field fill.
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
    }
}
