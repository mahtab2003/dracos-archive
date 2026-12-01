//! `dracarchive-gui` — the dracOS graphical archive manager, skeleton
//! (Phase 13 M3 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the manager window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a manager image before any live Wayland work.
//!
//! The archive handling is REAL: list + extract of plain `.tar`
//! archives through the repo's own `dracpkg::tar` reader — the
//! same safety rules as the `.drac` format (no absolute paths, no
//! `..`, no device nodes, no setuid, no duplicates, entry/size
//! caps). A hostile tar is rejected with its reason, never
//! extracted. A `.drac` package is tar+zstd, so opening one here
//! yields an honest "not a plain tar archive" error — packages
//! belong to `dracpkg`, not to the archive browser.
//!
//! Deliberate omissions (design §6): list + extract only —
//! create is later work, honestly labelled in the footer. The
//! live xdg-shell client is M3 step 2.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use dracpkg::tar::{self, Entry, EntryKind};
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
/// Info line baseline (path + entry count + total size).
pub const INFO_Y: i32 = 76;
/// First entry row top.
pub const LIST_Y0: u32 = 100;
/// Entry row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    ExtractAll,
    ExtractSelected,
}

/// Human size: "475 B", "1.2 KB", "3.4 MB".
pub fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

pub struct ArchiveViewer {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub load_error: Option<String>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub extracted_to: Option<PathBuf>,
    /// Destination used by the Extract keys; `None` means the
    /// keys report honestly that no destination is set.
    pub extract_dest: Option<PathBuf>,
    pub theme: Theme,
}

impl ArchiveViewer {
    /// Open a plain tar archive: read + parse with the repo's own
    /// tar reader. A corrupt, hostile or non-tar file yields
    /// `load_error` and no entries — never a panic.
    pub fn open(path: &Path, theme: Theme) -> ArchiveViewer {
        let mut viewer = ArchiveViewer {
            path: path.to_path_buf(),
            entries: Vec::new(),
            load_error: None,
            selected: 0,
            top: 0,
            status: String::new(),
            extracted_to: None,
            extract_dest: None,
            theme,
        };
        match fs::read(path) {
            Ok(bytes) => match tar::read_tar(&bytes) {
                Ok(entries) => {
                    viewer.status = format!(
                        "{} entries · {}",
                        entries.len(),
                        human_size(
                            entries
                                .iter()
                                .filter(|e| e.kind == EntryKind::File)
                                .map(|e| e.size)
                                .sum()
                        )
                    );
                    viewer.entries = entries;
                }
                Err(e) => {
                    viewer.load_error = Some(format!("not a plain tar archive: {e}"));
                    viewer.status = "open failed".to_string();
                }
            },
            Err(e) => {
                viewer.load_error = Some(format!("cannot read {}: {e}", path.display()));
                viewer.status = "read failed".to_string();
            }
        }
        viewer
    }

    /// Total size of the file entries (dirs/symlinks carry 0).
    pub fn total_size(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| e.kind == EntryKind::File)
            .map(|e| e.size)
            .sum()
    }

    pub fn set_extract_dest(&mut self, dest: PathBuf) {
        self.extract_dest = Some(dest);
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: ArchiveKey) {
        match key {
            ArchiveKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            ArchiveKey::Down => {
                if !self.entries.is_empty() && self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            ArchiveKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            ArchiveKey::PageDown => {
                if !self.entries.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.entries.len() - 1);
                    self.ensure_visible();
                }
            }
            ArchiveKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            ArchiveKey::End => {
                if !self.entries.is_empty() {
                    self.selected = self.entries.len() - 1;
                    self.ensure_visible();
                }
            }
            ArchiveKey::ExtractAll => match self.extract_dest.clone() {
                Some(dest) => match self.extract_all(&dest) {
                    Ok(()) => {}
                    Err(e) => self.status = format!("extract failed: {e}"),
                },
                None => {
                    self.status = "no extract destination set".to_string();
                }
            },
            ArchiveKey::ExtractSelected => match self.extract_dest.clone() {
                Some(dest) => match self.extract_selected(&dest) {
                    Ok(()) => {}
                    Err(e) => self.status = format!("extract failed: {e}"),
                },
                None => {
                    self.status = "no extract destination set".to_string();
                }
            },
        }
    }

    /// Extract every entry under `dest` (created if needed).
    /// Each path is re-validated and checked to stay inside
    /// `dest` — defence in depth on top of the reader's rules.
    pub fn extract_all(&mut self, dest: &Path) -> Result<(), String> {
        let entries = self.entries.clone();
        extract_entries(&entries, dest)?;
        self.extracted_to = Some(dest.to_path_buf());
        self.status = format!("extracted {} entries to {}", entries.len(), dest.display());
        Ok(())
    }

    /// Extract only the selected entry under `dest`.
    pub fn extract_selected(&mut self, dest: &Path) -> Result<(), String> {
        let entry = match self.entries.get(self.selected) {
            Some(e) => e.clone(),
            None => return Err("no entry selected".to_string()),
        };
        extract_entries(std::slice::from_ref(&entry), dest)?;
        self.extracted_to = Some(dest.to_path_buf());
        self.status = format!("extracted {} to {}", entry.path, dest.display());
        Ok(())
    }

    /// `N entries · total size` info line, or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!(
            "{} entries · {}",
            self.entries.len(),
            human_size(self.total_size())
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · X extract all · Enter extract selected · Esc close · Create archive: not yet implemented".to_string()
    }
}

/// Write entries under `dest`. Paths are re-validated here even
/// though the reader already validated them: the writer must
/// never trust its input.
pub fn extract_entries(entries: &[Entry], dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    for e in entries {
        tar::valid_payload_path(&e.path)?;
        let target = dest.join(&e.path);
        if !target.starts_with(dest) {
            return Err(format!("entry {:?} escapes the destination", e.path));
        }
        match e.kind {
            EntryKind::Dir => {
                fs::create_dir_all(&target)
                    .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
                fs::set_permissions(&target, fs::Permissions::from_mode(e.mode & 0o777))
                    .map_err(|e| format!("cannot set mode on {}: {e}", target.display()))?;
            }
            EntryKind::File => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                }
                fs::write(&target, &e.data)
                    .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
                fs::set_permissions(&target, fs::Permissions::from_mode(e.mode & 0o777))
                    .map_err(|e| format!("cannot set mode on {}: {e}", target.display()))?;
            }
            EntryKind::Symlink => {
                let link_target = String::from_utf8(e.data.clone())
                    .map_err(|_| format!("symlink {:?} target is not UTF-8", e.path))?;
                tar::symlink_target_ok(&e.path, &link_target)?;
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                }
                if fs::symlink_metadata(&target).is_ok() {
                    fs::remove_file(&target)
                        .map_err(|e| format!("cannot replace {}: {e}", target.display()))?;
                }
                symlink(&link_target, &target)
                    .map_err(|e| format!("cannot link {}: {e}", target.display()))?;
            }
        }
    }
    Ok(())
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

/// Truncate `text` (from the end, with an ellipsis) so a long
/// path fits `max_width` px — the start of a path is the useful
/// part here (dirs first).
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

pub fn render(viewer: &ArchiveViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    viewer: &ArchiveViewer,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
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
        "Archive Manager",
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

    // Entry list.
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
        let kind = match entry.kind {
            EntryKind::Dir => "D",
            EntryKind::File => "F",
            EntryKind::Symlink => "L",
        };
        let baseline = (y0 + 19) as i32;
        draw_text(
            &mut frame,
            font,
            kind,
            18.0,
            (CONTENT_X + 12) as i32,
            baseline,
            if idx == viewer.selected {
                accent
            } else {
                muted
            },
        );
        let shown = truncate_end(font, &entry.path, 18.0, 900.0);
        draw_text(
            &mut frame,
            font,
            &shown,
            18.0,
            (CONTENT_X + 36) as i32,
            baseline,
            text,
        );
        if entry.kind == EntryKind::File {
            let size = human_size(entry.size);
            let sw = text_width(font, &size, 18.0);
            draw_text(
                &mut frame,
                font,
                &size,
                18.0,
                (width - CONTENT_X - 16) as i32 - sw as i32,
                baseline,
                muted,
            );
        } else if entry.kind == EntryKind::Symlink {
            let target = String::from_utf8_lossy(&entry.data);
            let label = format!("→ {target}");
            draw_text(
                &mut frame,
                font,
                &truncate_end(font, &label, 18.0, 200.0),
                18.0,
                (width - CONTENT_X - 220) as i32,
                baseline,
                muted,
            );
        }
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
    use dracpkg::tar::{write_tar, EntryKind};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    fn file(path: &str, data: &[u8]) -> Entry {
        Entry {
            path: path.to_string(),
            kind: EntryKind::File,
            mode: 0o644,
            size: data.len() as u64,
            data: data.to_vec(),
        }
    }

    fn fixture_tar() -> Vec<u8> {
        let entries = vec![
            Entry {
                path: "docs".to_string(),
                kind: EntryKind::Dir,
                mode: 0o755,
                size: 0,
                data: Vec::new(),
            },
            file("docs/a.txt", b"hello archive"),
            file("b.txt", b"world"),
            Entry {
                path: "link".to_string(),
                kind: EntryKind::Symlink,
                mode: 0o777,
                size: 0,
                data: b"b.txt".to_vec(),
            },
        ];
        write_tar(&entries).unwrap()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dracarchive-gui-test-{name}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn open_fixture_lists_entries_with_sizes() {
        let dir = temp_dir("open");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        assert!(v.load_error.is_none(), "{:?}", v.load_error);
        assert_eq!(v.entries.len(), 4);
        assert_eq!(v.entries[0].kind, EntryKind::Dir);
        assert_eq!(v.entries[1].path, "docs/a.txt");
        assert_eq!(v.entries[1].size, 13);
        assert_eq!(v.total_size(), 18);
        assert_eq!(v.info_line(), "4 entries · 18 B");
    }

    #[test]
    fn selection_clamps_and_paging_follows() {
        let dir = temp_dir("paging");
        let mut entries = Vec::new();
        for i in 0..30 {
            entries.push(file(&format!("f{i:02}.txt"), b"x"));
        }
        let p = dir.join("many.tar");
        fs::write(&p, write_tar(&entries).unwrap()).unwrap();
        let mut v = ArchiveViewer::open(&p, theme());
        assert_eq!(v.entries.len(), 30);
        for _ in 0..25 {
            v.apply_key(ArchiveKey::Down);
        }
        assert_eq!(v.selected, 25);
        // Row 25 must be visible: top + 22 > 25.
        assert!(v.top + VISIBLE_ROWS > 25, "top {}", v.top);
        assert!(v.top <= 25, "top {}", v.top);
        v.apply_key(ArchiveKey::End);
        assert_eq!(v.selected, 29);
        v.apply_key(ArchiveKey::Home);
        assert_eq!((v.selected, v.top), (0, 0));
        v.apply_key(ArchiveKey::PageDown);
        assert_eq!(v.selected, 22);
        v.apply_key(ArchiveKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(ArchiveKey::Up);
        assert_eq!(v.selected, 0);
    }

    #[test]
    fn extract_all_round_trips_bytes_modes_and_symlink() {
        let dir = temp_dir("extract-all");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let mut v = ArchiveViewer::open(&p, theme());
        let dest = dir.join("out");
        v.extract_all(&dest).unwrap();
        assert_eq!(fs::read(dest.join("docs/a.txt")).unwrap(), b"hello archive");
        assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"world");
        assert_eq!(
            fs::read_link(dest.join("link")).unwrap().to_str().unwrap(),
            "b.txt"
        );
        // Modes survive (masked to 0o777, no setuid).
        let mode = fs::metadata(dest.join("docs/a.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644);
        assert!(v.status.contains("extracted 4 entries"));
        assert_eq!(v.extracted_to.as_deref(), Some(dest.as_path()));
    }

    #[test]
    fn extract_selected_writes_one_file_only() {
        let dir = temp_dir("extract-one");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let mut v = ArchiveViewer::open(&p, theme());
        v.apply_key(ArchiveKey::Down); // docs/a.txt
        assert_eq!(v.entries[v.selected].path, "docs/a.txt");
        let dest = dir.join("out");
        v.extract_selected(&dest).unwrap();
        assert_eq!(fs::read(dest.join("docs/a.txt")).unwrap(), b"hello archive");
        assert!(!dest.join("b.txt").exists());
        assert!(v.status.contains("extracted docs/a.txt"));
    }

    #[test]
    fn extract_keys_need_a_destination() {
        let dir = temp_dir("extract-nodest");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let mut v = ArchiveViewer::open(&p, theme());
        v.apply_key(ArchiveKey::ExtractAll);
        assert!(v.status.contains("no extract destination"));
        assert!(v.extracted_to.is_none());
        // With a destination the key does the real extract.
        let dest = dir.join("out");
        v.set_extract_dest(dest.clone());
        v.apply_key(ArchiveKey::ExtractAll);
        assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"world");
    }

    #[test]
    fn traversal_and_bad_checksum_archives_rejected() {
        let dir = temp_dir("rejected");
        // Traversal entry.
        let bad = write_tar(&[file("../evil", b"x")]).unwrap();
        let p = dir.join("bad.tar");
        fs::write(&p, bad).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        assert!(v.load_error.is_some());
        assert!(v.entries.is_empty());
        // Bad checksum.
        let mut good = fixture_tar();
        good[200] ^= 0x01;
        fs::write(&p, good).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        assert!(v.load_error.is_some());
        // Not a tar at all.
        fs::write(&p, b"hello, not a tar").unwrap();
        let v = ArchiveViewer::open(&p, theme());
        assert!(v.load_error.is_some());
    }

    #[test]
    fn human_size_formats() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(475), "475 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(2_500_000), "2.4 MB");
    }

    #[test]
    fn frame_pixels_bar_title_rows_selected_footer() {
        let dir = temp_dir("frame");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        let font = test_font();
        let frame = render(&v, &font);
        let pal = &v.theme.palette;
        let bg = pal.background.to_argb();
        let accent = pal.accent.to_argb();
        let field = pal.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0,
            "title text"
        );
        // Entry rows carry text.
        assert!(
            frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 4 * ROW_H) > 0,
            "entry rows"
        );
        // The selected row (row 0) is field-filled with an accent tick.
        assert!(
            frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000,
            "selected row fill"
        );
        assert!(
            frame.count_in(accent, CONTENT_X, LIST_Y0, CONTENT_X + 4, LIST_Y0 + ROW_H) > 0,
            "selected row tick"
        );
        // Footer carries the create-stub label.
        assert!(
            frame.count_not_in(bg, CONTENT_X, 684, 1256, 704) > 0,
            "footer line"
        );
    }

    #[test]
    fn frame_error_line_shows() {
        let dir = temp_dir("frame-err");
        let p = dir.join("bad.tar");
        fs::write(&p, b"not a tar").unwrap();
        let v = ArchiveViewer::open(&p, theme());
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
    fn extract_entries_rejects_traversal_and_escaping_symlink() {
        let dir = temp_dir("extract-rejects");
        let dest = dir.join("out");
        // A traversal file entry is refused by the writer even
        // though it was never passed through the reader.
        let bad = vec![file("../evil", b"x")];
        assert!(extract_entries(&bad, &dest).is_err());
        // A symlink to an absolute target is refused.
        let bad = vec![Entry {
            path: "l".to_string(),
            kind: EntryKind::Symlink,
            mode: 0o777,
            size: 0,
            data: b"/etc/passwd".to_vec(),
        }];
        assert!(extract_entries(&bad, &dest).is_err());
        // A symlink escaping the destination is refused.
        let bad = vec![Entry {
            path: "sub/l".to_string(),
            kind: EntryKind::Symlink,
            mode: 0o777,
            size: 0,
            data: b"../../out".to_vec(),
        }];
        assert!(extract_entries(&bad, &dest).is_err());
        // Nothing was written by the refused extracts.
        assert!(!dest.join("evil").exists());
        assert!(!dest.join("l").exists());
    }

    #[test]
    fn open_empty_tar() {
        let dir = temp_dir("empty");
        let p = dir.join("empty.tar");
        fs::write(&p, write_tar(&[]).unwrap()).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        assert!(v.load_error.is_none(), "{:?}", v.load_error);
        assert_eq!(v.entries.len(), 0);
        assert_eq!(v.total_size(), 0);
        assert_eq!(v.info_line(), "0 entries · 0 B");
    }

    #[test]
    fn render_at_guest_size_completes() {
        let dir = temp_dir("guest-size");
        let p = dir.join("a.tar");
        fs::write(&p, fixture_tar()).unwrap();
        let v = ArchiveViewer::open(&p, theme());
        let font = test_font();
        let frame = render_sized(&v, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = v.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }
}
