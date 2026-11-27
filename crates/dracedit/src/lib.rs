//! `dracedit` library: the buffer model behind the dracOS text
//! editor — load/save, cursor movement, search, bounded undo.
//! All filesystem and editing work lives here so it is
//! unit-testable without a terminal; the binary in `src/bin/`
//! owns only the TUI.
//!
//! Rules (design doc §7):
//! * Save is atomic: write a temp file in the same directory,
//!   fsync it, rename over the target, preserve the file's mode.
//! * Saving a file that changed on disk since it was opened (or
//!   last saved) refuses instead of silently overwriting.
//! * A file that is not writable opens read-only: a banner is
//!   shown and save refuses.
//! * Binary files (a NUL in the first 1024 bytes — the same rule
//!   as `dracfm-tui`'s `is_text_file`) are refused at open.
//! * A saved file always ends with exactly one trailing newline
//!   (a file opened without one gains it on save); CRLF lines
//!   are loaded with the `\r` stripped and saved as LF. An empty
//!   file stays empty (zero bytes).

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Undo history cap (snapshots). Editing past the cap drops the
/// oldest snapshot — undo is bounded, never unbounded memory.
pub const UNDO_CAP: usize = 200;

/// A snapshot of the buffer for one undo step.
#[derive(Debug, Clone)]
struct Snapshot {
    lines: Vec<String>,
    line: usize,
    col: usize,
}

/// The editor buffer: lines of text plus cursor, scroll, dirty
/// state, undo history, and the on-disk identity (mtime + mode)
/// used by the changed-on-disk refusal.
#[derive(Debug)]
pub struct Editor {
    pub lines: Vec<String>,
    /// Cursor line (0-based).
    pub line: usize,
    /// Cursor column in *characters* (not bytes) on that line.
    pub col: usize,
    /// First visible line (the binary owns rendering; the model
    /// keeps it so scrolling is unit-testable).
    pub top: usize,
    /// True once the buffer differs from what is on disk.
    pub dirty: bool,
    /// Path the buffer will be saved to.
    pub path: PathBuf,
    /// mtime of the file when it was opened / last saved; None
    /// for a file that does not exist yet on disk.
    pub saved_mtime: Option<SystemTime>,
    /// Mode of the file when opened / last saved (0o644 for a new
    /// file); preserved across saves.
    pub saved_mode: u32,
    /// True when the file is not writable: save refuses.
    pub read_only: bool,
    undo: Vec<Snapshot>,
    /// Last search query (for next/previous).
    pub last_query: Option<String>,
    /// Last match (line, col) — the search resumes after it.
    last_match: Option<(usize, usize)>,
}

impl Editor {
    /// An empty buffer for a path that does not exist yet.
    pub fn new(path: &Path) -> Editor {
        Editor {
            lines: vec![String::new()],
            line: 0,
            col: 0,
            top: 0,
            dirty: false,
            path: path.to_path_buf(),
            saved_mtime: None,
            saved_mode: 0o644,
            read_only: false,
            undo: Vec::new(),
            last_query: None,
            last_match: None,
        }
    }

    /// Load `path` into a buffer. A missing file yields a new
    /// empty buffer for that path; a binary file is refused.
    pub fn load(path: &Path) -> io::Result<Editor> {
        let data = match fs::read(path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Editor::new(path)),
            Err(e) => return Err(e),
        };
        if data[..data.len().min(1024)].contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a text file", path.display()),
            ));
        }
        let md = fs::metadata(path)?;
        let text = String::from_utf8_lossy(&data);
        let mut lines: Vec<String> = text
            .lines()
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        let read_only = md.permissions().mode() & 0o222 == 0;
        Ok(Editor {
            lines,
            line: 0,
            col: 0,
            top: 0,
            dirty: false,
            path: path.to_path_buf(),
            saved_mtime: md.modified().ok(),
            saved_mode: md.permissions().mode() & 0o7777,
            read_only,
            undo: Vec::new(),
            last_query: None,
            last_match: None,
        })
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn line_chars(&self, line: usize) -> usize {
        self.lines.get(line).map(|l| l.chars().count()).unwrap_or(0)
    }

    /// Bytes the buffer would be saved as: lines joined with
    /// `\n` plus one trailing newline; a single empty line saves
    /// as zero bytes (an empty file stays empty).
    pub fn to_bytes(&self) -> Vec<u8> {
        if self.lines.len() == 1 && self.lines[0].is_empty() {
            return Vec::new();
        }
        let mut s = self.lines.join("\n");
        s.push('\n');
        s.into_bytes()
    }

    fn clamp_cursor(&mut self) {
        if self.line >= self.lines.len() {
            self.line = self.lines.len().saturating_sub(1);
        }
        let len = self.line_chars(self.line);
        if self.col > len {
            self.col = len;
        }
    }

    /// Scroll `top` so the cursor line is visible in a
    /// `height`-line view.
    pub fn ensure_visible(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.line < self.top {
            self.top = self.line;
        } else if self.line >= self.top + height {
            self.top = self.line - height + 1;
        }
    }

    // -- cursor movement (all clamp, never panic) --

    pub fn move_left(&mut self) {
        self.clamp_cursor();
        if self.col > 0 {
            self.col -= 1;
        } else if self.line > 0 {
            self.line -= 1;
            self.col = self.line_chars(self.line);
        }
    }

    pub fn move_right(&mut self) {
        self.clamp_cursor();
        if self.col < self.line_chars(self.line) {
            self.col += 1;
        } else if self.line + 1 < self.lines.len() {
            self.line += 1;
            self.col = 0;
        }
    }

    pub fn move_up(&mut self) {
        self.clamp_cursor();
        if self.line > 0 {
            self.line -= 1;
            self.col = self.col.min(self.line_chars(self.line));
        }
    }

    pub fn move_down(&mut self) {
        self.clamp_cursor();
        if self.line + 1 < self.lines.len() {
            self.line += 1;
            self.col = self.col.min(self.line_chars(self.line));
        }
    }

    pub fn move_home(&mut self) {
        self.clamp_cursor();
        self.col = 0;
    }

    pub fn move_end(&mut self) {
        self.clamp_cursor();
        self.col = self.line_chars(self.line);
    }

    pub fn page_up(&mut self, height: usize) {
        self.clamp_cursor();
        let h = height.max(1);
        self.line = self.line.saturating_sub(h);
        self.col = self.col.min(self.line_chars(self.line));
        self.top = self.top.saturating_sub(h);
    }

    pub fn page_down(&mut self, height: usize) {
        self.clamp_cursor();
        let h = height.max(1);
        self.line = (self.line + h).min(self.lines.len() - 1);
        self.col = self.col.min(self.line_chars(self.line));
    }

    // -- editing (each mutating op pushes one undo snapshot) --

    fn push_undo(&mut self) {
        if self.undo.len() >= UNDO_CAP {
            self.undo.remove(0);
        }
        self.undo.push(Snapshot {
            lines: self.lines.clone(),
            line: self.line,
            col: self.col,
        });
    }

    fn byte_at(&self, line: usize, col_chars: usize) -> usize {
        let text = &self.lines[line];
        text.char_indices()
            .nth(col_chars)
            .map(|(i, _)| i)
            .unwrap_or(text.len())
    }

    pub fn insert_char(&mut self, ch: char) {
        if self.read_only {
            return;
        }
        self.clamp_cursor();
        self.push_undo();
        let byte = self.byte_at(self.line, self.col);
        self.lines[self.line].insert(byte, ch);
        self.col += 1;
        self.dirty = true;
    }

    /// Split the current line at the cursor (Enter).
    pub fn insert_newline(&mut self) {
        if self.read_only {
            return;
        }
        self.clamp_cursor();
        self.push_undo();
        let byte = self.byte_at(self.line, self.col);
        let rest = self.lines[self.line].split_off(byte);
        self.lines.insert(self.line + 1, rest);
        self.line += 1;
        self.col = 0;
        self.dirty = true;
    }

    pub fn backspace(&mut self) {
        if self.read_only {
            return;
        }
        self.clamp_cursor();
        if self.col == 0 && self.line == 0 {
            return;
        }
        self.push_undo();
        if self.col > 0 {
            let byte = self.byte_at(self.line, self.col - 1);
            let end = self.byte_at(self.line, self.col);
            self.lines[self.line].drain(byte..end);
            self.col -= 1;
        } else {
            // Join with the previous line.
            let cur = self.lines.remove(self.line);
            self.line -= 1;
            self.col = self.line_chars(self.line);
            self.lines[self.line].push_str(&cur);
        }
        self.dirty = true;
    }

    pub fn delete(&mut self) {
        if self.read_only {
            return;
        }
        self.clamp_cursor();
        if self.col == self.line_chars(self.line) && self.line + 1 >= self.lines.len() {
            return;
        }
        self.push_undo();
        if self.col < self.line_chars(self.line) {
            let byte = self.byte_at(self.line, self.col);
            let end = self.byte_at(self.line, self.col + 1);
            self.lines[self.line].drain(byte..end);
        } else {
            // Join with the next line.
            let next = self.lines.remove(self.line + 1);
            self.lines[self.line].push_str(&next);
        }
        self.dirty = true;
    }

    /// Undo the last mutating op. Returns false when there is
    /// nothing to undo.
    pub fn undo(&mut self) -> bool {
        let Some(snap) = self.undo.pop() else {
            return false;
        };
        self.lines = snap.lines;
        self.line = snap.line;
        self.col = snap.col;
        self.dirty = true;
        true
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    // -- search (literal substring, wraps around) --

    /// Find `query` from the cursor, forward (or backward).
    /// The match becomes the cursor; returns the match position
    /// or None. An empty query never matches. A fresh find
    /// includes a match starting exactly at the cursor; use
    /// [`find_next`] to move on from the current match.
    pub fn find(&mut self, query: &str, forward: bool) -> Option<(usize, usize)> {
        if query.is_empty() {
            return None;
        }
        self.last_query = Some(query.to_string());
        let found = if forward {
            self.find_forward(query, self.line, self.col)
                .or_else(|| self.find_forward(query, 0, 0))
        } else {
            self.find_backward(query, self.line, self.col + 1)
                .or_else(|| self.find_backward(query, self.lines.len() - 1, usize::MAX))
        };
        self.apply_found(found)
    }

    /// Continue the last search in the given direction, starting
    /// just past the current match (so it never returns the same
    /// match twice in a row).
    pub fn find_next(&mut self, forward: bool) -> Option<(usize, usize)> {
        let q = self.last_query.clone()?;
        let found = if forward {
            self.find_forward(&q, self.line, self.col + 1)
                .or_else(|| self.find_forward(&q, 0, 0))
        } else {
            self.find_backward(&q, self.line, self.col)
                .or_else(|| self.find_backward(&q, self.lines.len() - 1, usize::MAX))
        };
        self.apply_found(found)
    }

    fn apply_found(&mut self, found: Option<(usize, usize)>) -> Option<(usize, usize)> {
        if let Some((l, c)) = found {
            self.line = l;
            self.col = c;
            self.last_match = Some((l, c));
        }
        found
    }

    fn find_forward(
        &self,
        query: &str,
        from_line: usize,
        from_col: usize,
    ) -> Option<(usize, usize)> {
        for l in from_line..self.lines.len() {
            let text = &self.lines[l];
            let start = if l == from_line {
                self.byte_at(l, from_col.min(self.line_chars(l)))
            } else {
                0
            };
            if let Some(off) = text[start..].find(query) {
                let col = text[..start + off].chars().count();
                return Some((l, col));
            }
        }
        None
    }

    fn find_backward(
        &self,
        query: &str,
        from_line: usize,
        from_col: usize,
    ) -> Option<(usize, usize)> {
        let mut l = from_line as i64;
        while l >= 0 {
            let li = l as usize;
            let text = &self.lines[li];
            // A match counts only when it starts strictly before
            // the cursor (on the cursor's line) — so next/prev
            // never returns the match the cursor is already on.
            let limit = if li == from_line {
                self.byte_at(li, from_col.min(self.line_chars(li)))
            } else {
                text.len()
            };
            let mut last: Option<usize> = None;
            let mut start = 0;
            while start <= text.len() {
                match text[start..].find(query) {
                    Some(off) => {
                        let pos = start + off;
                        if pos < limit {
                            last = Some(pos);
                        }
                        start = pos + 1;
                    }
                    None => break,
                }
            }
            if let Some(pos) = last {
                let col = text[..pos].chars().count();
                return Some((li, col));
            }
            l -= 1;
        }
        None
    }

    // -- save --

    /// True when the file on disk has changed since it was opened
    /// or last saved (mtime differs). A file that does not exist
    /// yet (new file) has not changed.
    pub fn changed_on_disk(&self) -> bool {
        let Some(saved) = self.saved_mtime else {
            return false;
        };
        match fs::metadata(&self.path) {
            Ok(md) => md.modified().map(|m| m != saved).unwrap_or(false),
            Err(_) => false,
        }
    }

    /// Save to the current path. Refuses when read-only or when
    /// the file changed on disk since open/last save.
    pub fn save(&mut self) -> io::Result<()> {
        self.save_to(&self.path.clone())
    }

    /// Save to `path` (save-as): refuses a read-only target and
    /// a target that changed on disk since this buffer last saved
    /// to it. On success the buffer's path becomes `path`.
    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        if self.read_only && path == self.path {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is read-only", path.display()),
            ));
        }
        if path != self.path {
            // A save-as target that exists but is not writable is
            // refused the same way.
            if let Ok(md) = fs::metadata(path) {
                if md.permissions().mode() & 0o222 == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("{} is read-only", path.display()),
                    ));
                }
            }
        }
        // Changed-on-disk refusal (same-path only: a save-as to a
        // different path is a new file for this buffer).
        if path == self.path && self.changed_on_disk() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} changed on disk since it was opened; save refused",
                    path.display()
                ),
            ));
        }
        let bytes = self.to_bytes();
        write_atomic(path, &bytes, self.saved_mode)?;
        let md = fs::metadata(path)?;
        self.path = path.to_path_buf();
        self.saved_mtime = md.modified().ok();
        self.saved_mode = md.permissions().mode() & 0o7777;
        self.read_only = self.saved_mode & 0o222 == 0;
        self.dirty = false;
        Ok(())
    }
}

/// Atomic write: temp file in the same directory, fsync, rename
/// over the target, mode preserved, directory fsync best-effort.
/// The dracpkg `write_atomic` pattern, with the fsync the client
/// version lacks.
fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".dracedit-tmp-{}", std::process::id()));
    let r = (|| -> io::Result<()> {
        fs::write(&tmp, bytes)?;
        {
            let f = fs::File::open(&tmp)?;
            f.sync_all()?;
        }
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
        fs::rename(&tmp, path)?;
        // Best-effort directory fsync so the rename itself is
        // durable; a failure here does not fail the save.
        if let Ok(d) = fs::File::open(parent) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

/// True when the first bytes look like text: no NUL in the first
/// 1024 bytes (the `dracfm-tui` rule).
pub fn is_text_file(path: &Path) -> bool {
    use std::io::Read;
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut buf = [0u8; 1024];
    let n = match f.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return false,
    };
    !buf[..n].contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "dracedit-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write(path: &Path, data: &[u8]) {
        File::create(path).unwrap().write_all(data).unwrap();
    }

    #[test]
    fn load_and_save_round_trip() {
        let dir = tmpdir("roundtrip");
        let p = dir.join("a.txt");
        write(&p, b"hello\nworld\n");
        let mut ed = Editor::load(&p).unwrap();
        assert_eq!(ed.lines, vec!["hello".to_string(), "world".to_string()]);
        assert!(!ed.dirty);
        assert!(!ed.read_only);
        ed.line = 1;
        ed.col = 5;
        ed.insert_char('!');
        assert!(ed.dirty);
        ed.save().unwrap();
        assert!(!ed.dirty);
        assert_eq!(fs::read(&p).unwrap(), b"hello\nworld!\n");
        // Mode preserved: make it 0600, edit, save, still 0600.
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        let mut ed2 = Editor::load(&p).unwrap();
        ed2.insert_char('x');
        ed2.save().unwrap();
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_and_new_file() {
        let dir = tmpdir("empty");
        let p = dir.join("empty.txt");
        write(&p, b"");
        let ed = Editor::load(&p).unwrap();
        assert_eq!(ed.lines, vec![String::new()]);
        assert_eq!(ed.to_bytes(), b"");
        // A missing file is a new empty buffer.
        let q = dir.join("missing.txt");
        let mut ed2 = Editor::load(&q).unwrap();
        assert!(!ed2.dirty);
        ed2.insert_char('a');
        ed2.save().unwrap();
        assert_eq!(fs::read(&q).unwrap(), b"a\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trailing_newline_and_crlf_normalised() {
        let dir = tmpdir("crlf");
        let p = dir.join("c.txt");
        write(&p, b"one\r\ntwo");
        let mut ed = Editor::load(&p).unwrap();
        assert_eq!(ed.lines, vec!["one".to_string(), "two".to_string()]);
        ed.save().unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"one\ntwo\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn binary_refused() {
        let dir = tmpdir("bin");
        let p = dir.join("b.dat");
        write(&p, b"a\0b");
        assert!(Editor::load(&p).is_err());
        assert!(!is_text_file(&p));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn editing_ops_and_undo() {
        let mut ed = Editor::new(Path::new("/tmp/x"));
        ed.insert_char('a');
        ed.insert_char('b');
        assert_eq!(ed.lines, vec!["ab".to_string()]);
        ed.insert_newline();
        ed.insert_char('c');
        assert_eq!(ed.lines, vec!["ab".to_string(), "c".to_string()]);
        // Backspace at line start joins lines.
        ed.backspace();
        ed.backspace();
        assert_eq!(ed.lines, vec!["ab".to_string()]);
        // Delete at line end joins the next line.
        ed.insert_newline();
        ed.insert_char('d');
        ed.move_up();
        ed.move_end();
        ed.delete();
        assert_eq!(ed.lines, vec!["abd".to_string()]);
        // Undo walks back, one op at a time.
        assert!(ed.undo());
        assert_eq!(ed.lines, vec!["ab".to_string(), "d".to_string()]);
        while ed.undo() {}
        assert_eq!(ed.lines, vec![String::new()]);
        assert!(!ed.undo());
    }

    #[test]
    fn cursor_movement_clamps() {
        let mut ed = Editor::new(Path::new("/tmp/x"));
        ed.lines = vec!["ab".to_string(), "cdef".to_string(), String::new()];
        ed.line = 1;
        ed.col = 4;
        ed.move_up();
        assert_eq!((ed.line, ed.col), (0, 2)); // col clamps to "ab"
        ed.move_down();
        assert_eq!((ed.line, ed.col), (1, 2));
        ed.move_left();
        ed.move_left();
        ed.move_left(); // wraps to the previous line's end
        assert_eq!((ed.line, ed.col), (0, 2));
        ed.move_right();
        assert_eq!((ed.line, ed.col), (1, 0));
        ed.move_end();
        assert_eq!(ed.col, 4);
        ed.page_down(2);
        assert_eq!(ed.line, 2);
        ed.page_up(10);
        assert_eq!(ed.line, 0);
    }

    #[test]
    fn undo_is_bounded() {
        let mut ed = Editor::new(Path::new("/tmp/x"));
        for _ in 0..(UNDO_CAP + 5) {
            ed.insert_char('x');
        }
        assert_eq!(ed.undo_len(), UNDO_CAP);
        let mut n = 0;
        while ed.undo() {
            n += 1;
        }
        assert_eq!(n, UNDO_CAP);
    }

    #[test]
    fn search_forward_backward_wraps() {
        let mut ed = Editor::new(Path::new("/tmp/x"));
        ed.lines = vec![
            "foo bar".to_string(),
            "baz foo".to_string(),
            "no match".to_string(),
        ];
        assert_eq!(ed.find("foo", true), Some((0, 0)));
        assert_eq!(ed.find_next(true), Some((1, 4)));
        assert_eq!(ed.find_next(true), Some((0, 0))); // wraps
        assert_eq!(ed.find_next(false), Some((1, 4))); // back
        assert_eq!(ed.find_next(false), Some((0, 0)));
        assert_eq!(ed.find("zzz", true), None);
        assert_eq!(ed.find("", true), None);
    }

    #[test]
    fn read_only_refuses_save_and_edits() {
        let dir = tmpdir("ro");
        let p = dir.join("ro.txt");
        write(&p, b"locked\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
        let mut ed = Editor::load(&p).unwrap();
        assert!(ed.read_only);
        ed.insert_char('x');
        assert_eq!(ed.lines, vec!["locked".to_string()]); // edit ignored
        assert!(!ed.dirty);
        assert!(ed.save().is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changed_on_disk_refuses_save() {
        let dir = tmpdir("changed");
        let p = dir.join("c.txt");
        write(&p, b"v1\n");
        let mut ed = Editor::load(&p).unwrap();
        ed.insert_char('!');
        // External change: rewrite the file (new mtime).
        std::thread::sleep(std::time::Duration::from_millis(10));
        write(&p, b"v2 external\n");
        assert!(ed.changed_on_disk());
        assert!(ed.save().is_err());
        assert_eq!(fs::read(&p).unwrap(), b"v2 external\n"); // untouched
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_as_moves_buffer_and_preserves_mode() {
        let dir = tmpdir("saveas");
        let p = dir.join("a.txt");
        write(&p, b"hi\n");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let mut ed = Editor::load(&p).unwrap();
        ed.move_end();
        ed.insert_char('!');
        let q = dir.join("b.txt");
        ed.save_to(&q).unwrap();
        assert_eq!(ed.path, q);
        assert_eq!(fs::read(&q).unwrap(), b"hi!\n");
        assert_eq!(
            fs::metadata(&q).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read(&p).unwrap(), b"hi\n"); // original untouched
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_as_to_read_only_target_refused() {
        let dir = tmpdir("saveasro");
        let p = dir.join("a.txt");
        write(&p, b"hi\n");
        let q = dir.join("locked.txt");
        write(&q, b"locked\n");
        fs::set_permissions(&q, fs::Permissions::from_mode(0o444)).unwrap();
        let mut ed = Editor::load(&p).unwrap();
        ed.insert_char('!');
        assert!(ed.save_to(&q).is_err());
        assert_eq!(fs::read(&q).unwrap(), b"locked\n");
        fs::set_permissions(&q, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
