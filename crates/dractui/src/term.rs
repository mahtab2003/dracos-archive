//! A terminal session: raw mode, alternate screen, size, colour
//! mode. [`Terminal::enter`] refuses non-tty stdio and unknown
//! `TERM` values with a clear error instead of emitting garbage;
//! [`Drop`] always restores the terminal, even on panic.

use crate::sys;
use crate::theme::{ColorMode, Theme};

/// Minimum usable terminal size. Below this the apps cannot lay
/// out their widgets; refusing is better than a broken screen.
pub const MIN_COLS: u16 = 40;
pub const MIN_ROWS: u16 = 10;

/// Terminals we know how to drive. Anything else is refused with a
/// message naming TERM (see the design doc decision 1).
const TERM_256: &[&str] = &[
    "xterm-256color",
    "screen-256color",
    "tmux-256color",
    "alacritty",
    "kitty",
    "foot",
    "wezterm",
];
const TERM_16: &[&str] = &["xterm", "screen", "tmux", "linux", "vt100", "rxvt"];

/// An active TUI session. Owns the saved termios; dropping it (or
/// calling [`Terminal::leave`]) restores the terminal, shows the
/// cursor and leaves the alternate screen.
pub struct Terminal {
    saved: Option<sys::Termios>,
    pub mode: ColorMode,
    pub theme: Theme,
    pub left: bool,
}

impl Terminal {
    /// Refuse a non-tty stdin/stdout WITHOUT touching termios.
    /// CLIs whose subcommand loads config before the TUI starts
    /// (dracpkg reads its repo signing key in arg parsing) call
    /// this first, so the non-tty refusal fires before any load —
    /// the same "terminal first" order `enter()` enforces inside
    /// the apps (M3 dracedit lesson, Phase 8 M5 smoke failure).
    pub fn check_tty() -> std::io::Result<()> {
        if !sys::is_tty(0) || !sys::is_tty(1) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "dractui needs a terminal: stdin/stdout are not ttys",
            ));
        }
        Ok(())
    }

    /// Enter raw mode + alternate screen. Fails cleanly (terminal
    /// untouched) when stdin/stdout are not ttys, TERM is unknown,
    /// or the terminal is smaller than [`MIN_COLS`]x[`MIN_ROWS`].
    pub fn enter() -> std::io::Result<Terminal> {
        Self::check_tty()?;
        let term = std::env::var("TERM").unwrap_or_default();
        let mode = if std::env::var_os("NO_COLOR").is_some() {
            ColorMode::NoColor
        } else if TERM_256.contains(&term.as_str()) || term.ends_with("256color") {
            // Named 256-colour terminals, plus any other *-256color TERM.
            ColorMode::Ansi256
        } else if TERM_16.contains(&term.as_str()) {
            ColorMode::Ansi16
        } else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "dractui does not know terminal type {term:?}; set TERM to xterm-256color, screen, tmux or linux"
                ),
            ));
        };
        let (cols, rows) = sys::terminal_size()?;
        if cols < MIN_COLS || rows < MIN_ROWS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "terminal too small: need at least {MIN_COLS}x{MIN_ROWS}, got {cols}x{rows}"
                ),
            ));
        }
        let saved = sys::enable_raw_mode()?;
        // Alternate screen + hide cursor + clear. If any write
        // fails, restore the termios before reporting the error.
        let enter_seq = b"\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H";
        if let Err(e) = sys::write_all_stdout(enter_seq) {
            sys::restore_termios(&saved);
            return Err(e);
        }
        Ok(Terminal {
            saved: Some(saved),
            mode,
            theme: Theme::from_env(),
            left: false,
        })
    }

    /// Current terminal size in columns x rows.
    pub fn size(&self) -> std::io::Result<(u16, u16)> {
        sys::terminal_size()
    }

    /// Write already-rendered bytes to stdout.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        sys::write_all_stdout(bytes)
    }

    /// Leave the alternate screen and restore the terminal.
    /// Idempotent; also runs from `Drop`.
    pub fn leave(&mut self) {
        if self.left {
            return;
        }
        self.left = true;
        let _ = sys::write_all_stdout(b"\x1b[?25h\x1b[?1049l");
        if let Some(saved) = self.saved.take() {
            sys::restore_termios(&saved);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_lists_cover_common_terms() {
        assert!(TERM_256.contains(&"xterm-256color"));
        assert!(TERM_16.contains(&"linux"));
        assert!(TERM_16.contains(&"screen"));
    }
}
