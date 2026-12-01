//! `dracfm-gui` — the dracOS graphical file manager, skeleton
//! (Phase 12 M3 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the file-manager window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a file-manager image before any live
//! Wayland work.
//!
//! The listing is REAL: entries come from `dracfm-tui::list_dir`
//! (the same model the TUI file manager uses), so names, sizes,
//! kinds and symlink targets are whatever is actually on disk.
//! Navigation is real too: enter a directory, go to the parent,
//! move the selection, toggle hidden files, cycle the sort key.
//! A missing or unreadable directory is shown as an error line,
//! never a crash; unreadable entries are counted, never silently
//! dropped.
//!
//! Copy / Move / Delete / New Folder are honestly-labelled stubs
//! in this milestone: the toolbar shows them, the footer says
//! they are not implemented yet, and there is no write path
//! anywhere in this crate. A live layer-shell/xdg-shell client
//! is later work, not this milestone.

use std::fs;
use std::path::{Path, PathBuf};

use dracfm_tui::{list_dir, Entry, SortKey};
use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge (no sidebar in this app).
pub const CONTENT_X: u32 = 24;
/// First file row (below title, path, toolbar, column headers).
pub const ROW_Y0: u32 = 170;
/// File row height.
pub const ROW_DY: u32 = 30;
/// Rows per frame; further entries are counted, not drawn.
pub const MAX_ROWS: usize = 16;
/// Name column x (kind letter sits left of it).
pub const NAME_X: u32 = 64;
/// Size column x.
pub const SIZE_X: u32 = 860;
/// Type column x.
pub const TYPE_X: u32 = 1000;

/// File-manager state: one directory listing + selection.
pub struct FmState {
    pub theme: Theme,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    /// Entries `list_dir` could not read (counted, never silent).
    pub skipped: usize,
    /// Set when the directory itself could not be read.
    pub dir_error: Option<String>,
    pub selected: usize,
    pub show_hidden: bool,
    pub sort: SortKey,
    /// Last navigation message (broken symlink, root, not a dir).
    pub status: String,
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmKey {
    Up,
    Down,
    Enter,
    Parent,
    ToggleHidden,
    SortCycle,
}

impl FmState {
    /// Load `path` (hidden files off, sort by name).
    pub fn new(theme: Theme, path: &Path) -> FmState {
        let mut state = FmState {
            theme,
            path: path.to_path_buf(),
            entries: Vec::new(),
            skipped: 0,
            dir_error: None,
            selected: 0,
            show_hidden: false,
            sort: SortKey::Name,
            status: String::new(),
        };
        state.reload();
        state
    }

    /// Re-read the current directory with the current options.
    /// Selection resets to the first entry; the status line is
    /// cleared on a successful load.
    pub fn reload(&mut self) {
        match list_dir(&self.path, self.show_hidden, self.sort) {
            Ok((entries, skipped)) => {
                self.entries = entries;
                self.skipped = skipped;
                self.dir_error = None;
                self.status.clear();
            }
            Err(e) => {
                self.entries = Vec::new();
                self.skipped = 0;
                self.dir_error = Some(format!("cannot list {}: {e}", self.path.display()));
            }
        }
        self.selected = 0;
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    /// Move the selection by `delta` rows, clamped to the list.
    /// A no-op on an empty listing.
    pub fn move_selection(&mut self, delta: i32) {
        if self.entries.is_empty() {
            return;
        }
        let last = self.entries.len() as i32 - 1;
        let next = (self.selected as i32 + delta).clamp(0, last);
        self.selected = next as usize;
    }

    /// Enter the selected entry if it is a directory. A symlink
    /// is followed only when its target is a directory; a broken
    /// symlink or a symlink to a file stays put with a status
    /// message. Returns true only when the directory changed.
    pub fn enter_selected(&mut self) -> bool {
        let Some(entry) = self.selected_entry().cloned() else {
            self.status = "Nothing selected.".to_string();
            return false;
        };
        if entry.is_dir && !entry.is_symlink {
            self.path = entry.path;
            self.reload();
            return true;
        }
        if entry.is_symlink {
            match fs::metadata(&entry.path) {
                Ok(md) if md.is_dir() => {
                    self.path = entry.path;
                    self.reload();
                    return true;
                }
                Ok(_) => {
                    self.status = format!("{} points to a file, not a directory.", entry.name);
                    return false;
                }
                Err(_) => {
                    self.status = format!("{} is a broken symlink.", entry.name);
                    return false;
                }
            }
        }
        self.status = format!("{} is not a directory.", entry.name);
        false
    }

    /// Go to the parent directory. At the filesystem root there
    /// is no parent; the state stays put with a status message.
    pub fn go_parent(&mut self) -> bool {
        match self.path.parent() {
            Some(parent) => {
                self.path = parent.to_path_buf();
                self.reload();
                true
            }
            None => {
                self.status = "Already at the filesystem root.".to_string();
                false
            }
        }
    }

    /// Apply one keyboard action (the live client maps evdev
    /// codes to these; the state machine stays testable here).
    pub fn apply_key(&mut self, key: FmKey) {
        match key {
            FmKey::Up => self.move_selection(-1),
            FmKey::Down => self.move_selection(1),
            FmKey::Enter => {
                self.enter_selected();
            }
            FmKey::Parent => {
                self.go_parent();
            }
            FmKey::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                self.reload();
            }
            FmKey::SortCycle => {
                self.sort = self.sort.next();
                self.reload();
            }
        }
    }

    /// "N items" / "1 item" / "empty directory" / the load error.
    pub fn count_line(&self) -> String {
        if let Some(e) = &self.dir_error {
            return e.clone();
        }
        match self.entries.len() {
            0 => "empty directory".to_string(),
            1 => "1 item".to_string(),
            n => format!("{n} items"),
        }
    }

    /// Footer line (fixed position, never pushed off by a long
    /// list — the settings Users-page lesson): the count, the
    /// sort key, and the honest stub note.
    pub fn footer_line(&self) -> String {
        format!(
            "{} · sorted by {} — Copy / Move / Delete / New Folder are not implemented yet",
            self.count_line(),
            self.sort.label()
        )
    }
}

/// Type label for one row: "Directory", "File", "Symlink -> target"
/// (target truncated to fit the column), or "Other".
pub fn type_label(entry: &Entry) -> String {
    if entry.is_symlink {
        match &entry.link_target {
            Some(t) => format!("Symlink -> {}", t.display()),
            None => "Symlink".to_string(),
        }
    } else if entry.is_dir {
        "Directory".to_string()
    } else if entry.kind_letter() == '-' {
        "File".to_string()
    } else {
        "Other".to_string()
    }
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/
/// settings frames.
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
/// `max_width` px at `px`. A short string comes back unchanged.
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
        out.push(c);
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

/// Toolbar labels. All four are stubs in this milestone — the
/// footer line says so, and no write path exists behind them.
pub const TOOLBAR: [&str; 4] = ["Copy", "Move", "Delete", "New Folder"];

fn toolbar_button_width(font: &fontdue::Font, label: &str) -> u32 {
    text_width(font, label, 16.0).ceil() as u32 + 32
}

/// Row y for entry index `i` (0-based, first row at ROW_Y0).
pub fn row_y(i: usize) -> u32 {
    ROW_Y0 + i as u32 * ROW_DY
}

pub fn render(state: &FmState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &FmState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let selected = p.selected.to_argb();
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

    // Title + current path (truncated from the start: the tail
    // of a path is the useful part).
    draw_text(&mut frame, font, "Files", 28.0, CONTENT_X as i32, 64, text);
    let path_text = truncate_start(
        font,
        &state.path.display().to_string(),
        20.0,
        (width - 2 * CONTENT_X) as f32,
    );
    draw_text(
        &mut frame,
        font,
        &path_text,
        20.0,
        CONTENT_X as i32,
        100,
        muted,
    );

    // Toolbar: four stub buttons (field colour, muted text —
    // visibly not primary actions).
    let mut bx = CONTENT_X;
    for label in TOOLBAR {
        let bw = toolbar_button_width(font, label);
        fill_rect(&mut frame, bx, 112, bx + bw, 140, field);
        draw_text(&mut frame, font, label, 16.0, (bx + 16) as i32, 132, muted);
        bx += bw + 12;
    }

    // Column headers.
    draw_text(&mut frame, font, "Name", 16.0, NAME_X as i32, 162, muted);
    draw_text(&mut frame, font, "Size", 16.0, SIZE_X as i32, 162, muted);
    draw_text(&mut frame, font, "Type", 16.0, TYPE_X as i32, 162, muted);

    // Rows (or the empty / error state).
    if let Some(e) = &state.dir_error {
        draw_text(&mut frame, font, e, 20.0, CONTENT_X as i32, 192, text);
    } else if state.entries.is_empty() {
        draw_text(
            &mut frame,
            font,
            "(empty directory)",
            20.0,
            CONTENT_X as i32,
            192,
            muted,
        );
    } else {
        let shown = state.entries.len().min(MAX_ROWS);
        for (i, entry) in state.entries.iter().take(shown).enumerate() {
            let y = row_y(i);
            if i == state.selected {
                fill_rect(&mut frame, 12, y, width - 12, y + ROW_DY - 2, selected);
                fill_rect(&mut frame, 12, y, 16, y + ROW_DY - 2, accent);
            }
            // Kind letter tile (d / l / -), accent coloured.
            let kind = entry.kind_letter().to_string();
            draw_text(&mut frame, font, &kind, 20.0, 28, (y + 22) as i32, accent);
            let name = truncate_end(font, &entry.label(), 20.0, (SIZE_X - NAME_X - 16) as f32);
            draw_text(
                &mut frame,
                font,
                &name,
                20.0,
                NAME_X as i32,
                (y + 22) as i32,
                text,
            );
            draw_text(
                &mut frame,
                font,
                &entry.hint(),
                20.0,
                SIZE_X as i32,
                (y + 22) as i32,
                muted,
            );
            let ty = truncate_end(
                font,
                &type_label(entry),
                20.0,
                (width - TYPE_X - CONTENT_X) as f32,
            );
            draw_text(
                &mut frame,
                font,
                &ty,
                20.0,
                TYPE_X as i32,
                (y + 22) as i32,
                muted,
            );
        }
        if state.entries.len() > MAX_ROWS {
            draw_text(
                &mut frame,
                font,
                &format!("... and {} more", state.entries.len() - MAX_ROWS),
                20.0,
                CONTENT_X as i32,
                (row_y(MAX_ROWS) + 22) as i32,
                muted,
            );
        }
    }

    // Status message (broken symlink, root, ...) above the footer.
    if !state.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &state.status,
            16.0,
            CONTENT_X as i32,
            668,
            muted,
        );
    }
    // Fixed-position footer: never pushed off by a long list.
    draw_text(
        &mut frame,
        font,
        &state.footer_line(),
        16.0,
        CONTENT_X as i32,
        690,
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
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A fresh scratch directory, unique per test, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir()
                .join(format!("dracfm-gui-test-{tag}-{n}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }

        fn mkdir(&self, rel: &str) {
            fs::create_dir_all(self.0.join(rel)).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    fn fixture_tree() -> Scratch {
        let s = Scratch::new("tree");
        s.mkdir("docs");
        s.mkdir("src");
        s.mkdir("empty");
        s.write("docs/readme.txt", &vec![b'x'; 1200]);
        s.write("docs/notes.md", &vec![b'x'; 300]);
        s.write("src/main.rs", &vec![b'x'; 500]);
        s.write("photo.png", &vec![0u8; 2048]);
        s.write("README", b"hello world\n");
        symlink("docs", s.path().join("link-to-docs")).unwrap();
        symlink("missing-target", s.path().join("broken")).unwrap();
        s.write(".hidden", b"secret\n");
        s
    }

    #[test]
    fn load_lists_dirs_first_then_names() {
        let s = fixture_tree();
        let state = FmState::new(theme(), s.path());
        assert!(state.dir_error.is_none());
        let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
        // Directories first (docs, empty, src), then files and
        // symlinks by case-insensitive name.
        assert_eq!(
            names,
            [
                "docs",
                "empty",
                "src",
                "broken",
                "link-to-docs",
                "photo.png",
                "README"
            ],
            "unexpected order: {names:?}"
        );
    }

    #[test]
    fn hidden_files_hidden_by_default_shown_on_toggle() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        assert!(!state.entries.iter().any(|e| e.name == ".hidden"));
        let before = state.entries.len();
        state.apply_key(FmKey::ToggleHidden);
        assert!(state.show_hidden);
        assert!(state.entries.iter().any(|e| e.name == ".hidden"));
        assert_eq!(state.entries.len(), before + 1);
    }

    #[test]
    fn missing_dir_is_an_honest_error() {
        let state = FmState::new(theme(), Path::new("/nonexistent-dracfm-gui-dir"));
        assert!(state.dir_error.is_some());
        assert!(state.entries.is_empty());
        assert!(state.count_line().contains("cannot list"));
    }

    #[test]
    fn enter_dir_and_parent_round_trip() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        assert_eq!(state.entries[0].name, "docs");
        assert!(state.enter_selected());
        assert_eq!(state.path, s.path().join("docs"));
        assert_eq!(state.entries.len(), 2);
        assert_eq!(state.selected, 0);
        assert!(state.go_parent());
        assert_eq!(state.path, s.path());
    }

    #[test]
    fn enter_file_stays_put_with_status() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        let file_idx = state
            .entries
            .iter()
            .position(|e| e.name == "photo.png")
            .unwrap();
        state.selected = file_idx;
        assert!(!state.enter_selected());
        assert_eq!(state.path, s.path());
        assert!(state.status.contains("not a directory"));
    }

    #[test]
    fn enter_symlink_to_dir_follows() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        let link_idx = state
            .entries
            .iter()
            .position(|e| e.name == "link-to-docs")
            .unwrap();
        state.selected = link_idx;
        assert!(state.enter_selected());
        assert_eq!(state.entries.len(), 2);
    }

    #[test]
    fn enter_broken_symlink_stays_put() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        let broken_idx = state
            .entries
            .iter()
            .position(|e| e.name == "broken")
            .unwrap();
        state.selected = broken_idx;
        assert!(!state.enter_selected());
        assert_eq!(state.path, s.path());
        assert!(state.status.contains("broken symlink"));
    }

    #[test]
    fn parent_at_root_stays_put() {
        let mut state = FmState::new(theme(), Path::new("/"));
        assert!(!state.go_parent());
        assert_eq!(state.path, Path::new("/"));
        assert!(state.status.contains("filesystem root"));
    }

    #[test]
    fn selection_clamps_at_both_ends() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        state.move_selection(-5);
        assert_eq!(state.selected, 0);
        state.move_selection(1000);
        assert_eq!(state.selected, state.entries.len() - 1);
        state.move_selection(-1);
        assert_eq!(state.selected, state.entries.len() - 2);
    }

    #[test]
    fn sort_by_size_orders_largest_first() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        state.sort = SortKey::Size;
        state.reload();
        let sizes: Vec<u64> = state.entries.iter().map(|e| e.size).collect();
        let mut sorted = sizes.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(sizes, sorted, "size sort must be descending: {sizes:?}");
    }

    #[test]
    fn sort_cycle_round_trips_and_reloads() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        assert_eq!(state.sort, SortKey::Name);
        state.apply_key(FmKey::SortCycle);
        assert_eq!(state.sort, SortKey::Size);
        state.apply_key(FmKey::SortCycle);
        assert_eq!(state.sort, SortKey::Time);
        state.apply_key(FmKey::SortCycle);
        assert_eq!(state.sort, SortKey::Name);
        assert!(!state.entries.is_empty());
    }

    #[test]
    fn apply_key_drives_navigation() {
        let s = fixture_tree();
        let mut state = FmState::new(theme(), s.path());
        state.apply_key(FmKey::Down);
        assert_eq!(state.selected, 1);
        state.apply_key(FmKey::Up);
        assert_eq!(state.selected, 0);
        state.apply_key(FmKey::Enter);
        assert_eq!(state.path, s.path().join("docs"));
        state.apply_key(FmKey::Parent);
        assert_eq!(state.path, s.path());
    }

    #[test]
    fn type_labels_are_honest() {
        let s = fixture_tree();
        let state = FmState::new(theme(), s.path());
        let by_name = |n: &str| state.entries.iter().find(|e| e.name == n).unwrap();
        assert_eq!(type_label(by_name("docs")), "Directory");
        assert_eq!(type_label(by_name("photo.png")), "File");
        assert_eq!(type_label(by_name("link-to-docs")), "Symlink -> docs");
        assert_eq!(type_label(by_name("broken")), "Symlink -> missing-target");
    }

    #[test]
    fn truncate_end_keeps_short_strings() {
        let font = test_font();
        assert_eq!(truncate_end(&font, "short", 20.0, 500.0), "short");
        let long = "a".repeat(200);
        let out = truncate_end(&font, &long, 20.0, 100.0);
        assert!(out.ends_with('…'));
        assert!(text_width(&font, &out, 20.0) <= 100.0);
    }

    #[test]
    fn frame_pixels_bar_title_selected_row() {
        let s = fixture_tree();
        let state = FmState::new(theme(), s.path());
        let font = test_font();
        let frame = render(&state, &font);
        let p = &state.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 40, 400, 68) > 0,
            "title text"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 80, 900, 104) > 0,
            "path text"
        );
        // Selected row: the ember tick at x=14, and most of the row
        // band is the selected colour (text is the minority).
        assert_eq!(frame.pixel(14, row_y(0) + 14), accent, "selected tick");
        let selected = p.selected.to_argb();
        assert!(
            frame.count_in(selected, 12, row_y(0), 1268, row_y(0) + ROW_DY - 2) > 20_000,
            "selected row fill"
        );
        assert!(
            frame.count_not_in(bg, NAME_X, row_y(0), 800, row_y(0) + 26) > 0,
            "first row name text"
        );
    }

    #[test]
    fn frame_empty_dir_shows_empty_state() {
        let s = fixture_tree();
        let state = FmState::new(theme(), &s.path().join("empty"));
        let font = test_font();
        let frame = render(&state, &font);
        let bg = state.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, 170, 400, 196) > 0,
            "empty-state line"
        );
        assert_eq!(state.count_line(), "empty directory");
    }

    #[test]
    fn frame_missing_dir_shows_error() {
        let state = FmState::new(theme(), Path::new("/nonexistent-dracfm-gui-dir"));
        let font = test_font();
        let frame = render(&state, &font);
        let bg = state.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, 170, 1100, 196) > 0,
            "error line"
        );
    }

    #[test]
    fn render_at_guest_size_completes() {
        let s = fixture_tree();
        let state = FmState::new(theme(), s.path());
        let font = test_font();
        let frame = render_sized(&state, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = state.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }
}
