//! Interactive line editing for the dracsh REPL.
//!
//! The REPL reads command lines in raw mode (no canonical buffering,
//! no echo — the editor draws the line itself) so it can offer
//! cursor movement, history recall and the usual Ctrl-key editing
//! commands. Cooked mode is restored before any command runs, so
//! `read` and `select` see a normal terminal.
//!
//! The state machine (`KeyParser` + `LineEditor`) is pure and unit
//! tested; `read_line` wires it to fd 0 with termios.

use crate::sys;
use std::io::{self, BufRead, Write};

/// A key the editor understands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Char(char),
    Enter,
    CtrlC,
    CtrlD,
    CtrlA,
    CtrlE,
    CtrlU,
    CtrlK,
    CtrlW,
    CtrlL,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    Unknown,
}

/// What applying a key decided.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EditorAction {
    Continue,
    Submit,
    Interrupt,
    Eof,
}

/// Parse raw input bytes into keys. Escape sequences (`ESC [ A` …)
/// are parsed as a unit; a trailing partial sequence is held for the
/// next `feed` call, and a lone ESC is dropped when the next byte
/// shows it was not a sequence after all.
///
/// Decoded keys are queued: `read_line` drains them one at a time,
/// and any keys left after the first Enter belong to the NEXT
/// `read_line` call. Without the queue, a chunk holding several
/// pasted lines would lose every line after the first (the old code
/// broke out of the key loop on Submit and dropped the rest).
pub struct KeyParser {
    pending: Vec<u8>,
    keys: std::collections::VecDeque<Key>,
}

impl KeyParser {
    pub fn new() -> KeyParser {
        KeyParser {
            pending: Vec::new(),
            keys: std::collections::VecDeque::new(),
        }
    }

    /// Decode `bytes` into keys and queue them.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        let mut keys = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            let b = self.pending[i];
            if b == 0x1b {
                if i + 1 >= self.pending.len() {
                    break; // wait for more bytes
                }
                if self.pending[i + 1] != b'[' {
                    // Alt-key or a lone ESC: ignore the ESC.
                    i += 1;
                    continue;
                }
                // CSI: consume up to the final byte (0x40..=0x7e).
                let mut j = i + 2;
                while j < self.pending.len() && !(0x40..=0x7e).contains(&self.pending[j]) {
                    j += 1;
                }
                if j >= self.pending.len() {
                    break; // incomplete sequence: wait for more bytes
                }
                let final_byte = self.pending[j];
                let params = &self.pending[i + 2..j];
                keys.push(match (final_byte, params) {
                    (b'A', _) => Key::Up,
                    (b'B', _) => Key::Down,
                    (b'C', _) => Key::Right,
                    (b'D', _) => Key::Left,
                    (b'H', _) => Key::Home,
                    (b'F', _) => Key::End,
                    (b'~', p) if p == b"3" => Key::Delete,
                    (b'~', p) if p == b"1" || p == b"7" => Key::Home,
                    (b'~', p) if p == b"4" || p == b"8" => Key::End,
                    _ => Key::Unknown,
                });
                i = j + 1;
                continue;
            }
            match b {
                b'\r' | b'\n' => {
                    keys.push(Key::Enter);
                    i += 1;
                }
                0x03 => {
                    keys.push(Key::CtrlC);
                    i += 1;
                }
                0x04 => {
                    keys.push(Key::CtrlD);
                    i += 1;
                }
                0x01 => {
                    keys.push(Key::CtrlA);
                    i += 1;
                }
                0x05 => {
                    keys.push(Key::CtrlE);
                    i += 1;
                }
                0x15 => {
                    keys.push(Key::CtrlU);
                    i += 1;
                }
                0x0b => {
                    keys.push(Key::CtrlK);
                    i += 1;
                }
                0x17 => {
                    keys.push(Key::CtrlW);
                    i += 1;
                }
                0x0c => {
                    keys.push(Key::CtrlL);
                    i += 1;
                }
                0x7f | 0x08 => {
                    keys.push(Key::Backspace);
                    i += 1;
                }
                _ => {
                    // A printable character, possibly multi-byte UTF-8.
                    let need = if b < 0x80 {
                        1
                    } else if (0xc2..=0xdf).contains(&b) {
                        2
                    } else if (0xe0..=0xef).contains(&b) {
                        3
                    } else if (0xf0..=0xf4).contains(&b) {
                        4
                    } else {
                        // Invalid lead byte: drop it.
                        i += 1;
                        continue;
                    };
                    if i + need > self.pending.len() {
                        break; // wait for the rest of the character
                    }
                    match std::str::from_utf8(&self.pending[i..i + need]) {
                        Ok(s) => {
                            keys.push(Key::Char(s.chars().next().unwrap()));
                            i += need;
                        }
                        Err(_) => {
                            // Invalid UTF-8: drop the lead byte.
                            i += 1;
                        }
                    }
                }
            }
        }
        self.pending.drain(..i);
        self.keys.extend(keys);
    }

    /// Next queued key, if any. Keys decoded from a chunk that held
    /// more than one line stay queued here for the next `read_line`.
    pub fn next_key(&mut self) -> Option<Key> {
        self.keys.pop_front()
    }
}

/// The editable line: buffer, cursor, and history navigation state.
pub struct LineEditor<'a> {
    buf: Vec<char>,
    cursor: usize,
    prompt: String,
    history: &'a mut Vec<String>,
    /// Index into `history` being shown, or `None` for the
    /// in-progress line.
    hist_pos: Option<usize>,
    /// The in-progress line, saved when history recall starts.
    saved_line: Vec<char>,
    /// Set by Ctrl-L: the next redraw clears the screen first.
    clear_screen: bool,
}

impl<'a> LineEditor<'a> {
    pub fn new(prompt: String, history: &'a mut Vec<String>) -> LineEditor<'a> {
        LineEditor {
            buf: Vec::new(),
            cursor: 0,
            prompt,
            history,
            hist_pos: None,
            saved_line: Vec::new(),
            clear_screen: false,
        }
    }

    pub fn line(&self) -> String {
        self.buf.iter().collect()
    }

    pub fn apply(&mut self, key: Key) -> EditorAction {
        match key {
            Key::Char(c) => {
                self.buf.insert(self.cursor, c);
                self.cursor += 1;
            }
            Key::Enter => return EditorAction::Submit,
            Key::CtrlC => return EditorAction::Interrupt,
            Key::CtrlD => {
                if self.buf.is_empty() {
                    return EditorAction::Eof;
                }
                // Delete the character under the cursor (bash).
                if self.cursor < self.buf.len() {
                    self.buf.remove(self.cursor);
                }
            }
            Key::CtrlA => self.cursor = 0,
            Key::CtrlE => self.cursor = self.buf.len(),
            Key::CtrlU => {
                self.buf.clear();
                self.cursor = 0;
            }
            Key::CtrlK => {
                self.buf.truncate(self.cursor);
            }
            Key::CtrlW => {
                // Delete the word before the cursor (whitespace,
                // then non-whitespace).
                while self.cursor > 0 && self.buf[self.cursor - 1].is_whitespace() {
                    self.buf.remove(self.cursor - 1);
                    self.cursor -= 1;
                }
                while self.cursor > 0 && !self.buf[self.cursor - 1].is_whitespace() {
                    self.buf.remove(self.cursor - 1);
                    self.cursor -= 1;
                }
            }
            Key::CtrlL => self.clear_screen = true,
            Key::Backspace => {
                if self.cursor > 0 {
                    self.buf.remove(self.cursor - 1);
                    self.cursor -= 1;
                }
            }
            Key::Delete => {
                if self.cursor < self.buf.len() {
                    self.buf.remove(self.cursor);
                }
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.buf.len()),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.buf.len(),
            Key::Up => self.history_step(-1),
            Key::Down => self.history_step(1),
            Key::Unknown => {}
        }
        EditorAction::Continue
    }

    /// Move through history: -1 is older, +1 is newer. The
    /// in-progress line is saved on first recall and restored when
    /// stepping past the newest entry.
    fn history_step(&mut self, dir: i32) {
        if self.history.is_empty() {
            return;
        }
        match self.hist_pos {
            None => {
                if dir < 0 {
                    self.saved_line = self.buf.clone();
                    self.hist_pos = Some(self.history.len() - 1);
                    self.show_history();
                }
            }
            Some(i) => {
                if dir < 0 {
                    if i > 0 {
                        self.hist_pos = Some(i - 1);
                        self.show_history();
                    }
                } else if i + 1 < self.history.len() {
                    self.hist_pos = Some(i + 1);
                    self.show_history();
                } else {
                    self.hist_pos = None;
                    self.buf = self.saved_line.clone();
                    self.cursor = self.buf.len();
                }
            }
        }
    }

    fn show_history(&mut self) {
        if let Some(i) = self.hist_pos {
            self.buf = self.history[i].chars().collect();
            self.cursor = self.buf.len();
        }
    }

    /// Redraw the prompt + line and reposition the cursor: carriage
    /// return, clear to end of line, print, then move left when the
    /// cursor is not at the end.
    pub fn redraw(&mut self, out: &mut dyn Write) {
        let mut s = String::new();
        if self.clear_screen {
            s.push_str("\x1b[2J\x1b[H");
            self.clear_screen = false;
        }
        s.push('\r');
        s.push_str("\x1b[K");
        s.push_str(&self.prompt);
        s.push_str(&self.line());
        if self.cursor < self.buf.len() {
            s.push_str(&format!("\x1b[{}D", self.buf.len() - self.cursor));
        }
        let _ = out.write_all(s.as_bytes());
    }
}

/// What `read_line` returned.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadLineOutcome {
    Line(String),
    Eof,
    Interrupt,
}

/// Read one physical line with line editing. The terminal is put in
/// raw mode for the read and restored before returning, so commands
/// run with a normal terminal.
///
/// `parser` is owned by the caller and persists across calls: keys
/// decoded from a chunk that held several lines (a paste, or a driver
/// sending the next command early) stay queued for the next call
/// instead of being dropped with the first Enter.
pub fn read_line(
    prompt: &str,
    history: &mut Vec<String>,
    parser: &mut KeyParser,
) -> ReadLineOutcome {
    let saved = match sys::enable_raw_mode() {
        Ok(t) => t,
        Err(_) => return read_line_cooked(prompt),
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut editor = LineEditor::new(prompt.to_string(), history);
    editor.redraw(&mut out);
    let _ = out.flush();
    let mut chunk = [0u8; 64];
    let outcome = 'read: loop {
        // Drain keys decoded from earlier reads first.
        while let Some(k) = parser.next_key() {
            match editor.apply(k) {
                EditorAction::Continue => {
                    editor.redraw(&mut out);
                    let _ = out.flush();
                }
                EditorAction::Submit => break 'read ReadLineOutcome::Line(editor.line()),
                EditorAction::Interrupt => break 'read ReadLineOutcome::Interrupt,
                EditorAction::Eof => break 'read ReadLineOutcome::Eof,
            }
        }
        match sys::do_read(0, &mut chunk) {
            Ok(0) => break ReadLineOutcome::Eof,
            Ok(n) => parser.feed(&chunk[..n]),
            Err(_) => break ReadLineOutcome::Eof,
        }
    };
    sys::restore_termios(&saved);
    match &outcome {
        ReadLineOutcome::Line(_) => {
            let _ = writeln!(out);
        }
        ReadLineOutcome::Interrupt => {
            let _ = out.write_all(b"^C\n");
        }
        ReadLineOutcome::Eof => {
            let _ = out.write_all(b"\n");
        }
    }
    let _ = out.flush();
    outcome
}

/// Fallback when raw mode is unavailable: plain line reading.
fn read_line_cooked(prompt: &str) -> ReadLineOutcome {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let _ = out.write_all(prompt.as_bytes());
    let _ = out.flush();
    let stdin = io::stdin();
    let mut line = String::new();
    match stdin.lock().read_line(&mut line) {
        Ok(0) => ReadLineOutcome::Eof,
        Ok(_) => {
            let line = line.strip_suffix('\n').unwrap_or(&line);
            ReadLineOutcome::Line(line.to_string())
        }
        Err(_) => ReadLineOutcome::Eof,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_keys(parser: &mut KeyParser, bytes: &[u8]) -> Vec<Key> {
        parser.feed(bytes);
        let mut out = Vec::new();
        while let Some(k) = parser.next_key() {
            out.push(k);
        }
        out
    }

    #[test]
    fn key_parser_basics() {
        let mut p = KeyParser::new();
        assert_eq!(
            feed_keys(&mut p, b"ab"),
            vec![Key::Char('a'), Key::Char('b')]
        );
        assert_eq!(feed_keys(&mut p, b"\r"), vec![Key::Enter]);
        assert_eq!(feed_keys(&mut p, b"\x03"), vec![Key::CtrlC]);
        assert_eq!(feed_keys(&mut p, b"\x7f"), vec![Key::Backspace]);
        assert_eq!(
            feed_keys(&mut p, b"\x1b[A\x1b[B\x1b[C\x1b[D"),
            vec![Key::Up, Key::Down, Key::Right, Key::Left]
        );
        assert_eq!(
            feed_keys(&mut p, b"\x1b[3~\x1b[H\x1b[F"),
            vec![Key::Delete, Key::Home, Key::End]
        );
        // A lone ESC is dropped, not mistaken for a sequence.
        assert_eq!(feed_keys(&mut p, b"\x1b"), Vec::<Key>::new());
        assert_eq!(feed_keys(&mut p, b"x"), vec![Key::Char('x')]);
        // A sequence split across feeds still parses.
        assert_eq!(feed_keys(&mut p, b"\x1b["), Vec::<Key>::new());
        assert_eq!(feed_keys(&mut p, b"A"), vec![Key::Up]);
        // Multi-byte UTF-8.
        assert_eq!(feed_keys(&mut p, "é".as_bytes()), vec![Key::Char('é')]);
    }

    #[test]
    fn keys_after_first_enter_survive_for_next_read() {
        // Regression: a chunk holding two pasted lines used to lose the
        // second line (read_line broke out of the key loop on Submit and
        // dropped the rest). The queue must keep them for the next call.
        let mut p = KeyParser::new();
        p.feed(b"echo one\necho two\n");
        // Consume the first line, as read_line does on Submit.
        let mut first = Vec::new();
        loop {
            match p.next_key() {
                Some(Key::Enter) => break,
                Some(k) => first.push(k),
                None => panic!("first Enter missing"),
            }
        }
        assert_eq!(
            first,
            vec![
                Key::Char('e'),
                Key::Char('c'),
                Key::Char('h'),
                Key::Char('o'),
                Key::Char(' '),
                Key::Char('o'),
                Key::Char('n'),
                Key::Char('e'),
            ]
        );
        // The second line is still queued, intact.
        let mut second = Vec::new();
        while let Some(k) = p.next_key() {
            second.push(k);
        }
        assert_eq!(
            second,
            vec![
                Key::Char('e'),
                Key::Char('c'),
                Key::Char('h'),
                Key::Char('o'),
                Key::Char(' '),
                Key::Char('t'),
                Key::Char('w'),
                Key::Char('o'),
                Key::Enter,
            ]
        );
        assert_eq!(p.next_key(), None);
    }

    #[test]
    fn editor_edits_and_cursor() {
        let mut hist = Vec::new();
        let mut e = LineEditor::new("$ ".to_string(), &mut hist);
        for k in [
            Key::Char('e'),
            Key::Char('c'),
            Key::Char('h'),
            Key::Char('o'),
        ] {
            assert_eq!(e.apply(k), EditorAction::Continue);
        }
        assert_eq!(e.line(), "echo");
        assert_eq!(e.apply(Key::Left), EditorAction::Continue);
        assert_eq!(e.apply(Key::Char('X')), EditorAction::Continue);
        assert_eq!(e.line(), "echXo");
        assert_eq!(e.apply(Key::Backspace), EditorAction::Continue);
        assert_eq!(e.line(), "echo");
        assert_eq!(e.apply(Key::CtrlA), EditorAction::Continue);
        assert_eq!(e.apply(Key::Char('!')), EditorAction::Continue);
        assert_eq!(e.line(), "!echo");
        assert_eq!(e.apply(Key::CtrlK), EditorAction::Continue);
        assert_eq!(e.line(), "!");
        assert_eq!(e.apply(Key::CtrlU), EditorAction::Continue);
        assert_eq!(e.line(), "");
        assert_eq!(e.apply(Key::CtrlD), EditorAction::Eof);
    }

    #[test]
    fn editor_history_recall() {
        let mut hist = vec!["first".to_string(), "second".to_string()];
        let mut e = LineEditor::new("$ ".to_string(), &mut hist);
        assert_eq!(e.apply(Key::Char('x')), EditorAction::Continue);
        assert_eq!(e.apply(Key::Up), EditorAction::Continue);
        assert_eq!(e.line(), "second");
        assert_eq!(e.apply(Key::Up), EditorAction::Continue);
        assert_eq!(e.line(), "first");
        assert_eq!(e.apply(Key::Up), EditorAction::Continue);
        assert_eq!(e.line(), "first"); // stays at the oldest
        assert_eq!(e.apply(Key::Down), EditorAction::Continue);
        assert_eq!(e.line(), "second");
        assert_eq!(e.apply(Key::Down), EditorAction::Continue);
        assert_eq!(e.line(), "x"); // back to the in-progress line
    }

    #[test]
    fn editor_ctrl_w_deletes_word() {
        let mut hist = Vec::new();
        let mut e = LineEditor::new("$ ".to_string(), &mut hist);
        for c in "echo  hello".chars() {
            e.apply(Key::Char(c));
        }
        assert_eq!(e.apply(Key::CtrlW), EditorAction::Continue);
        assert_eq!(e.line(), "echo  ");
        assert_eq!(e.apply(Key::CtrlW), EditorAction::Continue);
        assert_eq!(e.line(), "");
    }
}
