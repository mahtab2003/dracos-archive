//! Keyboard input: a byte-fed parser turning terminal escape
//! sequences into [`Key`] values, plus a [`KeyReader`] that reads
//! fd 0 with a timeout so a lone ESC key is not confused with the
//! start of an escape sequence.
//!
//! The parser never panics on any byte stream: unknown sequences
//! become [`Key::Unknown`] (swallowed), invalid UTF-8 becomes
//! U+FFFD, and a truncated sequence at the end of a feed is held
//! until more bytes arrive or [`Parser::flush`] is called after a
//! read timeout. Modifier parameters (`;5` in CSI) are ignored in
//! v1 — Ctrl+Arrow is not distinguished from Arrow (recorded as a
//! limit in the design doc).

use crate::sys;

/// One key press, as the app sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A printable character (including UTF-8).
    Char(char),
    /// Ctrl + letter (e.g. `Ctrl('c')` for byte 0x03).
    Ctrl(char),
    /// Alt + character (ESC followed by the character).
    Alt(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// Shift+Tab.
    BackTab,
    /// F1–F12.
    F(u8),
    /// A sequence the parser recognises as input but has no meaning
    /// for (e.g. bracketed-paste markers). Swallowed by apps.
    Unknown,
}

/// Incremental parser for terminal input bytes.
#[derive(Debug, Default)]
pub struct Parser {
    /// Bytes not yet consumed into a key (a truncated sequence).
    buf: Vec<u8>,
}

enum ParseOut {
    /// A complete key was consumed (bytes used).
    Key(Key, usize),
    /// The buffered bytes are a truncated sequence; wait for more.
    NeedMore,
    /// The buffered bytes are junk; drop `n` bytes, emit nothing.
    Drop(usize),
}

impl Parser {
    pub fn new() -> Parser {
        Parser { buf: Vec::new() }
    }

    /// Bytes still held as a truncated sequence.
    pub fn pending_len(&self) -> usize {
        self.buf.len()
    }

    /// True when the held bytes are exactly one bare ESC.
    pub fn pending_bare_esc(&self) -> bool {
        self.buf.len() == 1 && self.buf[0] == 0x1b
    }

    /// Feed bytes; returns every complete key parsed. A truncated
    /// sequence at the end is held for the next feed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.buf.extend_from_slice(bytes);
        let mut keys = Vec::new();
        loop {
            match Self::parse_one(&self.buf) {
                ParseOut::Key(k, n) => {
                    keys.push(k);
                    self.buf.drain(..n);
                }
                ParseOut::Drop(n) => {
                    self.buf.drain(..n);
                }
                ParseOut::NeedMore => break,
            }
            if self.buf.is_empty() {
                break;
            }
        }
        keys
    }

    /// Called after a read timeout: whatever is held cannot complete
    /// (the terminal sent a lone ESC, or a truncated sequence).
    /// A bare ESC becomes [`Key::Escape`]; anything else is dropped
    /// as [`Key::Unknown`] — one key, never a spray of junk.
    pub fn flush(&mut self) -> Vec<Key> {
        if self.buf.is_empty() {
            return Vec::new();
        }
        let keys = if self.pending_bare_esc() {
            vec![Key::Escape]
        } else {
            vec![Key::Unknown]
        };
        self.buf.clear();
        keys
    }

    /// Try to parse one key from the front of `buf`.
    fn parse_one(buf: &[u8]) -> ParseOut {
        if buf.is_empty() {
            return ParseOut::NeedMore;
        }
        let b = buf[0];
        match b {
            0x00 => ParseOut::Key(Key::Ctrl('@'), 1),
            0x01..=0x08 => ParseOut::Key(Key::Ctrl((b + b'a' - 1) as char), 1),
            0x09 => ParseOut::Key(Key::Tab, 1),
            0x0a | 0x0d => ParseOut::Key(Key::Enter, 1),
            0x0b | 0x0c => ParseOut::Key(Key::Ctrl((b + b'a' - 1) as char), 1),
            0x0e..=0x1a => ParseOut::Key(Key::Ctrl((b + b'a' - 1) as char), 1),
            0x1c => ParseOut::Key(Key::Ctrl('\\'), 1),
            0x1d => ParseOut::Key(Key::Ctrl(']'), 1),
            0x1e => ParseOut::Key(Key::Ctrl('^'), 1),
            0x1f => ParseOut::Key(Key::Ctrl('_'), 1),
            0x1b => Self::parse_escape(buf),
            0x7f => ParseOut::Key(Key::Backspace, 1),
            0x20..=0x7e => ParseOut::Key(Key::Char(b as char), 1),
            _ => Self::parse_utf8(buf),
        }
    }

    /// Parse an ESC-prefixed sequence. `buf[0]` is 0x1b.
    fn parse_escape(buf: &[u8]) -> ParseOut {
        if buf.len() == 1 {
            return ParseOut::NeedMore;
        }
        match buf[1] {
            b'[' => Self::parse_csi(buf),
            b'O' => Self::parse_ss3(buf),
            0x1b => ParseOut::Key(Key::Escape, 1),
            0x20..=0x7e => ParseOut::Key(Key::Alt(buf[1] as char), 2),
            0x7f => ParseOut::Key(Key::Alt('\u{7f}'), 2),
            _ => ParseOut::Drop(1), // ESC + junk byte: drop the ESC.
        }
    }

    /// Parse a CSI sequence: `ESC [ params final`.
    fn parse_csi(buf: &[u8]) -> ParseOut {
        // Find the final byte (0x40-0x7e). Parameters are 0x30-0x3f.
        let mut i = 2;
        while i < buf.len() {
            let b = buf[i];
            if (0x40..=0x7e).contains(&b) {
                let final_byte = b;
                let params = &buf[2..i];
                return Self::csi_key(params, final_byte, i + 1);
            }
            if !(0x30..=0x3f).contains(&b) {
                // Not a parameter byte and not a final byte: junk.
                return ParseOut::Drop(i + 1);
            }
            i += 1;
        }
        ParseOut::NeedMore
    }

    /// Map CSI parameters + final byte to a key. `consumed` is the
    /// total bytes of the sequence.
    fn csi_key(params: &[u8], final_byte: u8, consumed: usize) -> ParseOut {
        let first_param: Option<u32> = {
            let s = std::str::from_utf8(params).unwrap_or("");
            let head = s.split(';').next().unwrap_or("");
            if head.is_empty() {
                None
            } else {
                head.parse::<u32>().ok()
            }
        };
        let key = match final_byte {
            b'A' => Key::Up,
            b'B' => Key::Down,
            b'C' => Key::Right,
            b'D' => Key::Left,
            b'H' => Key::Home,
            b'F' => Key::End,
            b'Z' => Key::BackTab,
            b'~' => match first_param {
                Some(1) | Some(7) => Key::Home,
                Some(2) => Key::Insert,
                Some(3) => Key::Delete,
                Some(4) | Some(8) => Key::End,
                Some(5) => Key::PageUp,
                Some(6) => Key::PageDown,
                Some(11) => Key::F(1),
                Some(12) => Key::F(2),
                Some(13) => Key::F(3),
                Some(14) => Key::F(4),
                Some(15) => Key::F(5),
                Some(17) => Key::F(6),
                Some(18) => Key::F(7),
                Some(19) => Key::F(8),
                Some(20) => Key::F(9),
                Some(21) => Key::F(10),
                Some(23) => Key::F(11),
                Some(24) => Key::F(12),
                // 200~/201~ are bracketed-paste markers; anything
                // else numeric is an unknown key.
                _ => Key::Unknown,
            },
            _ => Key::Unknown,
        };
        ParseOut::Key(key, consumed)
    }

    /// Parse an SS3 sequence: `ESC O x`.
    fn parse_ss3(buf: &[u8]) -> ParseOut {
        if buf.len() < 3 {
            return ParseOut::NeedMore;
        }
        let key = match buf[2] {
            b'A' => Key::Up,
            b'B' => Key::Down,
            b'C' => Key::Right,
            b'D' => Key::Left,
            b'H' => Key::Home,
            b'F' => Key::End,
            b'P' => Key::F(1),
            b'Q' => Key::F(2),
            b'R' => Key::F(3),
            b'S' => Key::F(4),
            _ => Key::Unknown,
        };
        ParseOut::Key(key, 3)
    }

    /// Parse a UTF-8 character starting at `buf[0]` (>= 0x80).
    fn parse_utf8(buf: &[u8]) -> ParseOut {
        let first = buf[0];
        // 0x80-0xbf are continuation bytes on their own, 0xc0/0xc1
        // are overlong leads, 0xf8-0xff are never lead bytes: none
        // of these can start a character — one replacement char.
        if !(0xc2..=0xf7).contains(&first) {
            return ParseOut::Key(Key::Char('\u{FFFD}'), 1);
        }
        let need = if first >= 0xf0 {
            4
        } else if first >= 0xe0 {
            3
        } else {
            2
        };
        if buf.len() < need {
            // Valid prefix so far (continuation bytes in range)?
            // If yes, wait for the rest; if no, the lead is junk.
            if buf[1..].iter().all(|b| (0x80..=0xbf).contains(b)) {
                return ParseOut::NeedMore;
            }
            return ParseOut::Key(Key::Char('\u{FFFD}'), 1);
        }
        match std::str::from_utf8(&buf[..need]) {
            Ok(s) => ParseOut::Key(Key::Char(s.chars().next().unwrap()), need),
            Err(_) => ParseOut::Key(Key::Char('\u{FFFD}'), 1),
        }
    }
}

/// Reads keys from fd 0, disambiguating a lone ESC from an escape
/// sequence with a short wait (50 ms) after a bare ESC is seen.
#[derive(Default)]
pub struct KeyReader {
    parser: Parser,
}

impl KeyReader {
    pub fn new() -> KeyReader {
        KeyReader {
            parser: Parser::new(),
        }
    }

    /// Read until at least one key is available or `timeout_ms`
    /// elapses. Returns the keys read (possibly empty on timeout).
    /// A bare ESC is only returned as [`Key::Escape`] after a
    /// further 50 ms with no continuation bytes.
    pub fn poll(&mut self, timeout_ms: i32) -> std::io::Result<Vec<Key>> {
        let mut buf = [0u8; 256];
        let n = sys::read_timeout(&mut buf, timeout_ms)?;
        if n == 0 {
            // Nothing arrived: if a sequence was already pending it
            // cannot complete now.
            if self.parser.pending_len() > 0 {
                return Ok(self.parser.flush());
            }
            return Ok(Vec::new());
        }
        let mut keys = self.parser.feed(&buf[..n]);
        // A bare ESC might be the start of a sequence split across
        // reads: wait once, briefly, for a continuation.
        if self.parser.pending_bare_esc() {
            let n2 = sys::read_timeout(&mut buf, 50)?;
            if n2 > 0 {
                keys.extend(self.parser.feed(&buf[..n2]));
            } else {
                keys.extend(self.parser.flush());
            }
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<Key> {
        Parser::new().feed(bytes)
    }

    #[test]
    fn printable_and_control() {
        assert_eq!(parse(b"a"), vec![Key::Char('a')]);
        assert_eq!(parse(b"\x03"), vec![Key::Ctrl('c')]);
        assert_eq!(parse(b"\x1a"), vec![Key::Ctrl('z')]);
        assert_eq!(parse(b"\x09"), vec![Key::Tab]);
        assert_eq!(parse(b"\r"), vec![Key::Enter]);
        assert_eq!(parse(b"\x7f"), vec![Key::Backspace]);
        assert_eq!(parse(b"\x00"), vec![Key::Ctrl('@')]);
    }

    #[test]
    fn arrows_home_end_pgup_pgdn() {
        assert_eq!(parse(b"\x1b[A"), vec![Key::Up]);
        assert_eq!(parse(b"\x1b[B"), vec![Key::Down]);
        assert_eq!(parse(b"\x1b[C"), vec![Key::Right]);
        assert_eq!(parse(b"\x1b[D"), vec![Key::Left]);
        assert_eq!(parse(b"\x1b[H"), vec![Key::Home]);
        assert_eq!(parse(b"\x1b[F"), vec![Key::End]);
        assert_eq!(parse(b"\x1b[5~"), vec![Key::PageUp]);
        assert_eq!(parse(b"\x1b[6~"), vec![Key::PageDown]);
        assert_eq!(parse(b"\x1b[3~"), vec![Key::Delete]);
        assert_eq!(parse(b"\x1b[2~"), vec![Key::Insert]);
        assert_eq!(parse(b"\x1b[Z"), vec![Key::BackTab]);
    }

    #[test]
    fn function_keys() {
        assert_eq!(parse(b"\x1b[11~"), vec![Key::F(1)]);
        assert_eq!(parse(b"\x1b[15~"), vec![Key::F(5)]);
        assert_eq!(parse(b"\x1b[24~"), vec![Key::F(12)]);
        assert_eq!(parse(b"\x1bOP"), vec![Key::F(1)]);
        assert_eq!(parse(b"\x1bOQ"), vec![Key::F(2)]);
    }

    #[test]
    fn modifiers_ignored_but_key_survives() {
        // Ctrl+Up arrives as ESC [ 1 ; 5 A — v1 maps it to Up.
        assert_eq!(parse(b"\x1b[1;5A"), vec![Key::Up]);
    }

    #[test]
    fn alt_char() {
        assert_eq!(parse(b"\x1bx"), vec![Key::Alt('x')]);
    }

    #[test]
    fn lone_esc_becomes_escape_on_flush() {
        let mut p = Parser::new();
        assert!(p.feed(b"\x1b").is_empty());
        assert_eq!(p.flush(), vec![Key::Escape]);
    }

    #[test]
    fn split_sequence_across_feeds() {
        let mut p = Parser::new();
        assert!(p.feed(b"\x1b[").is_empty());
        assert_eq!(p.feed(b"A"), vec![Key::Up]);
    }

    #[test]
    fn utf8_multibyte_and_invalid() {
        assert_eq!(parse("é".as_bytes()), vec![Key::Char('é')]);
        assert_eq!(parse("→".as_bytes()), vec![Key::Char('→')]);
        // A lone continuation byte: replacement char, no panic.
        assert_eq!(parse(b"\x80"), vec![Key::Char('\u{FFFD}')]);
        // Invalid lead byte 0xFF: replacement char.
        assert_eq!(parse(b"\xff"), vec![Key::Char('\u{FFFD}')]);
    }

    #[test]
    fn unknown_sequence_swallowed() {
        // ESC [ 9 9 9 ~ is not a known key.
        assert_eq!(parse(b"\x1b[999~"), vec![Key::Unknown]);
        // Bracketed-paste markers are swallowed.
        assert_eq!(parse(b"\x1b[200~"), vec![Key::Unknown]);
    }

    #[test]
    fn multiple_keys_in_one_feed() {
        assert_eq!(
            parse(b"ab\x1b[A\x03"),
            vec![Key::Char('a'), Key::Char('b'), Key::Up, Key::Ctrl('c')]
        );
    }
}
