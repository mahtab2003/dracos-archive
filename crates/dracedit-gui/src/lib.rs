//! `dracedit-gui` — the dracOS graphical text editor, skeleton
//! (Phase 13 M2 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the editor window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has an editor image before any live Wayland
//! work.
//!
//! The buffer IS the `dracedit` model (design D5): open/save go
//! through `dracedit::Editor`, so the save is atomic, a file
//! that changed on disk since open refuses instead of silently
//! overwriting, a read-only file opens with a banner and refuses
//! to save, and a binary file is refused at open. The GUI is a
//! new view on that tested model, not a second editor.
//!
//! Deliberate omissions (design §4): single file, no tabs, no
//! syntax highlighting, no find UI yet (the model has find; the
//! UI is later work), no horizontal scroll — long lines truncate
//! at the frame edge. The live xdg-shell client is `src/live.rs`
//! (`dracedit-gui --live --file PATH`, M2 step 2).

use std::fs;
use std::path::{Path, PathBuf};

use dracedit::Editor;
use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
/// Frame height.
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// First text line (top edge of the text area).
pub const TEXT_Y0: u32 = 132;
/// Text line height.
pub const LINE_DY: u32 = 23;
/// Text lines per frame.
pub const VISIBLE_LINES: usize = 22;
/// Text x (after the line-number gutter).
pub const TEXT_X: u32 = 96;
/// Status line baseline.
pub const STATUS_Y: i32 = 660;
/// Footer baseline.
pub const FOOTER_Y: i32 = 690;
/// Text size.
pub const TEXT_PX: f32 = 20.0;

/// One keyboard action (unit-testable, no Wayland). The live
/// client maps evdev codes to these; `Save` is Ctrl+S there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKey {
    Char(char),
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Save,
    Undo,
}

/// Editor GUI state: the `dracedit` buffer + the view state
/// around it (status message, open error).
pub struct EditorGui {
    pub theme: Theme,
    pub editor: Editor,
    /// Last action message (saved, refused, undone, ...).
    pub status: String,
    /// Set when the file could not be opened (binary, unreadable
    /// directory, permission): the frame shows this instead of
    /// text, never a rendered buffer of a file we refused.
    pub load_error: Option<String>,
}

impl EditorGui {
    /// Open `path` through the `dracedit` model. A missing file
    /// yields an empty buffer for that path; a binary file yields
    /// `load_error` with an empty buffer kept for rendering.
    pub fn open(theme: Theme, path: &Path) -> EditorGui {
        match Editor::load(path) {
            Ok(editor) => EditorGui {
                theme,
                editor,
                status: String::new(),
                load_error: None,
            },
            Err(e) => EditorGui {
                theme,
                editor: Editor::new(path),
                status: String::new(),
                load_error: Some(format!("cannot open {}: {e}", path.display())),
            },
        }
    }

    /// Save through the model (atomic; refuses a changed-on-disk
    /// or read-only file). The `Err` string is user-facing.
    pub fn save(&mut self) -> Result<(), String> {
        if self.load_error.is_some() {
            return Err("nothing loaded to save".to_string());
        }
        self.editor.save().map_err(|e| format!("save refused: {e}"))
    }

    fn ensure_visible(&mut self) {
        self.editor.ensure_visible(VISIBLE_LINES);
    }

    /// Apply one key. Editing keys on a read-only buffer are
    /// refused with a status message (the model would refuse the
    /// save anyway; refusing the edit keeps the buffer honest).
    pub fn apply_key(&mut self, key: EditKey) {
        if self.load_error.is_some() {
            self.status = "No file loaded.".to_string();
            return;
        }
        let editing = matches!(
            key,
            EditKey::Char(_) | EditKey::Backspace | EditKey::Delete | EditKey::Enter
        );
        if editing && self.editor.read_only {
            self.status = "Read-only: this file cannot be edited.".to_string();
            return;
        }
        match key {
            EditKey::Char(c) => {
                if c.is_control() {
                    return;
                }
                self.editor.insert_char(c);
                self.ensure_visible();
                self.status.clear();
            }
            EditKey::Backspace => {
                self.editor.backspace();
                self.ensure_visible();
                self.status.clear();
            }
            EditKey::Delete => {
                self.editor.delete();
                self.ensure_visible();
                self.status.clear();
            }
            EditKey::Left => {
                self.editor.move_left();
                self.ensure_visible();
            }
            EditKey::Right => {
                self.editor.move_right();
                self.ensure_visible();
            }
            EditKey::Up => {
                self.editor.move_up();
                self.ensure_visible();
            }
            EditKey::Down => {
                self.editor.move_down();
                self.ensure_visible();
            }
            EditKey::Home => {
                self.editor.move_home();
                self.ensure_visible();
            }
            EditKey::End => {
                self.editor.move_end();
                self.ensure_visible();
            }
            EditKey::PageUp => {
                self.editor.page_up(VISIBLE_LINES);
                self.ensure_visible();
            }
            EditKey::PageDown => {
                self.editor.page_down(VISIBLE_LINES);
                self.ensure_visible();
            }
            EditKey::Enter => {
                self.editor.insert_newline();
                self.ensure_visible();
                self.status.clear();
            }
            EditKey::Save => match self.save() {
                Ok(()) => {
                    self.status = format!("Saved {}", self.editor.path.display());
                }
                Err(e) => {
                    self.status = e;
                }
            },
            EditKey::Undo => {
                if self.editor.undo() {
                    self.ensure_visible();
                    self.status = "Undid the last edit.".to_string();
                } else {
                    self.status = "Nothing to undo.".to_string();
                }
            }
        }
    }

    /// Status line: path, cursor, dirty state.
    pub fn status_line(&self) -> String {
        let modified = if self.editor.dirty {
            " ● modified"
        } else {
            ""
        };
        format!(
            "{} · line {}, col {}{}",
            self.editor.path.display(),
            self.editor.line + 1,
            self.editor.col + 1,
            modified
        )
    }

    /// Footer line (fixed position, never pushed off by a long
    /// file — the settings Users-page lesson).
    pub fn footer_line(&self) -> String {
        "Ctrl+S save · Ctrl+Z undo · Esc close".to_string()
    }

    /// Baseline y for visible line index `i` (0-based).
    pub fn line_baseline(i: usize) -> i32 {
        TEXT_Y0 as i32 + i as i32 * LINE_DY as i32 + 17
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

pub fn render(gui: &EditorGui, font: &fontdue::Font) -> Frame {
    render_sized(gui, font, WIDTH, HEIGHT)
}

pub fn render_sized(gui: &EditorGui, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &gui.theme.palette;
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

    // Title + path line (+ dirty marker + READ-ONLY banner).
    draw_text(
        &mut frame,
        font,
        "Text Editor",
        28.0,
        CONTENT_X as i32,
        64,
        text,
    );
    let mut path_text = gui.editor.path.display().to_string();
    if gui.editor.dirty {
        path_text.push_str(" ●");
    }
    if gui.editor.read_only {
        path_text.push_str("  READ-ONLY");
    }
    let path_text = truncate_start(font, &path_text, 20.0, (width - 2 * CONTENT_X) as f32);
    draw_text(
        &mut frame,
        font,
        &path_text,
        20.0,
        CONTENT_X as i32,
        100,
        if gui.editor.read_only { accent } else { muted },
    );

    if let Some(e) = &gui.load_error {
        draw_text(&mut frame, font, e, 20.0, CONTENT_X as i32, 192, text);
    } else {
        // Visible lines with gutter numbers.
        let top = gui.editor.top;
        let shown = gui
            .editor
            .line_count()
            .saturating_sub(top)
            .min(VISIBLE_LINES);
        for i in 0..shown {
            let li = top + i;
            let line = &gui.editor.lines[li];
            let baseline = EditorGui::line_baseline(i);
            let num = format!("{}", li + 1);
            let nw = text_width(font, &num, 16.0);
            draw_text(
                &mut frame,
                font,
                &num,
                16.0,
                (TEXT_X - 12) as i32 - nw as i32,
                baseline,
                muted,
            );
            let shown_line = truncate_end(font, line, TEXT_PX, (width - TEXT_X - CONTENT_X) as f32);
            draw_text(
                &mut frame,
                font,
                &shown_line,
                TEXT_PX,
                TEXT_X as i32,
                baseline,
                text,
            );
            // Cursor block on the cursor line.
            if li == gui.editor.line {
                let prefix: String = line.chars().take(gui.editor.col).collect();
                let cx = TEXT_X as i32 + text_width(font, &prefix, TEXT_PX) as i32;
                fill_rect(
                    &mut frame,
                    cx.max(0) as u32,
                    (baseline - 18).max(0) as u32,
                    (cx + 12).max(0) as u32,
                    (baseline + 4).max(0) as u32,
                    accent,
                );
            }
        }
        if gui.editor.line_count() - top > VISIBLE_LINES {
            draw_text(
                &mut frame,
                font,
                &format!(
                    "... and {} more lines",
                    gui.editor.line_count() - top - VISIBLE_LINES
                ),
                16.0,
                CONTENT_X as i32,
                EditorGui::line_baseline(VISIBLE_LINES) - 4,
                muted,
            );
        }
    }

    // Status message (saved / refused / ...) above the footer.
    if !gui.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &truncate_end(font, &gui.status, 16.0, (width - 2 * CONTENT_X) as f32),
            16.0,
            CONTENT_X as i32,
            STATUS_Y - 22,
            muted,
        );
    }
    // Fixed-position status + footer lines.
    draw_text(
        &mut frame,
        font,
        &truncate_end(
            font,
            &gui.status_line(),
            16.0,
            (width - 2 * CONTENT_X) as f32,
        ),
        16.0,
        CONTENT_X as i32,
        STATUS_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        &gui.footer_line(),
        16.0,
        CONTENT_X as i32,
        FOOTER_Y,
        muted,
    );
    let _ = field;
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A fresh scratch directory, unique per test, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "dracedit-gui-test-{tag}-{n}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&p, bytes).unwrap();
            p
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

    fn type_text(gui: &mut EditorGui, text: &str) {
        for c in text.chars() {
            gui.apply_key(EditKey::Char(c));
        }
    }

    #[test]
    fn open_text_file_loads_content() {
        let s = Scratch::new("open");
        let p = s.write("note.txt", b"hello\nworld\n");
        let gui = EditorGui::open(theme(), &p);
        assert!(gui.load_error.is_none());
        assert_eq!(gui.editor.line_count(), 2);
        assert_eq!(gui.editor.lines[0], "hello");
        assert_eq!(gui.editor.lines[1], "world");
        assert_eq!((gui.editor.line, gui.editor.col), (0, 0));
        assert!(!gui.editor.dirty);
    }

    #[test]
    fn open_missing_file_is_an_empty_buffer() {
        let s = Scratch::new("missing");
        let p = s.path().join("new.txt");
        let gui = EditorGui::open(theme(), &p);
        assert!(gui.load_error.is_none());
        assert_eq!(gui.editor.line_count(), 1);
        assert_eq!(gui.editor.lines[0], "");
        assert_eq!(gui.editor.path, p);
    }

    #[test]
    fn open_binary_file_is_refused() {
        let s = Scratch::new("binary");
        let mut bytes = vec![b'a'; 100];
        bytes[50] = 0;
        let p = s.write("blob.bin", &bytes);
        let gui = EditorGui::open(theme(), &p);
        assert!(gui.load_error.is_some());
        assert!(gui.load_error.as_ref().unwrap().contains("not a text file"));
    }

    #[test]
    fn type_and_save_round_trips_through_the_real_file() {
        let s = Scratch::new("save");
        let p = s.write("note.txt", b"first\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let mut gui = EditorGui::open(theme(), &p);
        gui.apply_key(EditKey::End);
        type_text(&mut gui, " line");
        assert!(gui.editor.dirty);
        gui.apply_key(EditKey::Save);
        assert!(gui.status.starts_with("Saved"));
        assert!(!gui.editor.dirty);
        assert_eq!(fs::read_to_string(&p).unwrap(), "first line\n");
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o640,
            "save must preserve the file mode"
        );
    }

    #[test]
    fn save_refuses_after_an_external_edit() {
        let s = Scratch::new("conflict");
        let p = s.write("note.txt", b"original\n");
        let mut gui = EditorGui::open(theme(), &p);
        type_text(&mut gui, "!");
        // Somebody else rewrites the file on disk. The sleep is
        // the dracedit pattern: this filesystem's mtime granularity
        // is ~1 ms, so a rewrite in the same tick would carry the
        // same mtime and the conflict check could not see it.
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&p, b"someone else was here\n").unwrap();
        assert!(gui.editor.changed_on_disk());
        gui.apply_key(EditKey::Save);
        assert!(
            gui.status.contains("changed on disk"),
            "status must name the refusal: {}",
            gui.status
        );
        assert_eq!(fs::read_to_string(&p).unwrap(), "someone else was here\n");
    }

    #[test]
    fn save_refuses_a_read_only_file() {
        let s = Scratch::new("readonly");
        let p = s.write("note.txt", b"do not touch\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
        let mut gui = EditorGui::open(theme(), &p);
        assert!(gui.editor.read_only);
        gui.apply_key(EditKey::Save);
        assert!(
            gui.status.contains("read-only"),
            "status must name the refusal: {}",
            gui.status
        );
        assert_eq!(fs::read_to_string(&p).unwrap(), "do not touch\n");
        // Restoring the mode so the scratch cleanup can remove it.
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn edit_keys_are_refused_on_a_read_only_file() {
        let s = Scratch::new("roedit");
        let p = s.write("note.txt", b"abc\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
        let mut gui = EditorGui::open(theme(), &p);
        gui.apply_key(EditKey::Char('x'));
        assert_eq!(gui.editor.lines[0], "abc");
        assert!(gui.status.contains("Read-only"));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn undo_restores_the_previous_text() {
        let s = Scratch::new("undo");
        let p = s.write("note.txt", b"abc\n");
        let mut gui = EditorGui::open(theme(), &p);
        gui.apply_key(EditKey::End);
        type_text(&mut gui, "def");
        assert_eq!(gui.editor.lines[0], "abcdef");
        // Undo is per edit (one snapshot per inserted char), so
        // three undos remove "def".
        gui.apply_key(EditKey::Undo);
        assert_eq!(gui.editor.lines[0], "abcde");
        gui.apply_key(EditKey::Undo);
        gui.apply_key(EditKey::Undo);
        assert_eq!(gui.editor.lines[0], "abc");
        assert!(gui.status.contains("Undid"));
    }

    #[test]
    fn cursor_clamps_at_buffer_ends() {
        let s = Scratch::new("clamp");
        let p = s.write("note.txt", b"ab\ncd\n");
        let mut gui = EditorGui::open(theme(), &p);
        gui.apply_key(EditKey::Left);
        assert_eq!((gui.editor.line, gui.editor.col), (0, 0));
        gui.apply_key(EditKey::Up);
        assert_eq!((gui.editor.line, gui.editor.col), (0, 0));
        gui.apply_key(EditKey::Down);
        gui.apply_key(EditKey::Down);
        gui.apply_key(EditKey::Down);
        assert_eq!(gui.editor.line, 1);
        gui.apply_key(EditKey::End);
        gui.apply_key(EditKey::Right);
        assert_eq!((gui.editor.line, gui.editor.col), (1, 2));
    }

    #[test]
    fn page_keys_move_the_view() {
        let s = Scratch::new("page");
        let mut content = String::new();
        for i in 0..60 {
            content.push_str(&format!("line {i}\n"));
        }
        let p = s.write("long.txt", content.as_bytes());
        let mut gui = EditorGui::open(theme(), &p);
        gui.apply_key(EditKey::PageDown);
        assert_eq!(gui.editor.line, VISIBLE_LINES, "page down moves one screen");
        assert_eq!(
            gui.editor.top, 1,
            "ensure_visible scrolls so line 22 is last visible"
        );
        gui.apply_key(EditKey::PageUp);
        assert_eq!(gui.editor.line, 0);
        assert_eq!(gui.editor.top, 0);
    }

    #[test]
    fn frame_pixels_bar_title_text_cursor() {
        let s = Scratch::new("frame");
        let p = s.write("note.txt", b"hello world\nsecond line\n");
        let gui = EditorGui::open(theme(), &p);
        let font = test_font();
        let frame = render(&gui, &font);
        let pal = &gui.theme.palette;
        let bg = pal.background.to_argb();
        let accent = pal.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 40, 300, 68) > 0,
            "title text"
        );
        assert!(
            frame.count_not_in(bg, TEXT_X, 132, 600, 156) > 0,
            "first text line"
        );
        // Cursor block: accent fill at the start of line 1.
        let baseline = EditorGui::line_baseline(0);
        assert!(
            frame.count_in(
                accent,
                TEXT_X,
                (baseline - 18) as u32,
                TEXT_X + 12,
                (baseline + 4) as u32
            ) > 100,
            "cursor block"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 644, 1200, 664) > 0,
            "status line"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 674, 900, 694) > 0,
            "footer line"
        );
    }

    #[test]
    fn frame_read_only_banner_shows() {
        let s = Scratch::new("roframe");
        let p = s.write("note.txt", b"locked\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
        let gui = EditorGui::open(theme(), &p);
        let font = test_font();
        let frame = render(&gui, &font);
        let bg = gui.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, 80, 900, 104) > 0,
            "path line with READ-ONLY banner"
        );
        assert!(gui.status_line().contains("note.txt"));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn render_at_guest_size_completes() {
        let s = Scratch::new("guest");
        let p = s.write("note.txt", b"hello\n");
        let gui = EditorGui::open(theme(), &p);
        let font = test_font();
        let frame = render_sized(&gui, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = gui.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }
}
