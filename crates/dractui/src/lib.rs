//! `dractui` — the dracOS TUI framework (Phase 8 M1).
//!
//! Stdlib-only Rust: raw-mode terminal handling, a double-buffered
//! ANSI renderer, an escape-sequence input parser, and widgets
//! (list, text field, dialog, text view, progress bar, status bar)
//! in the §8 dark-first palette with light and high-contrast themes.
//!
//! The framework never panics on terminal input or geometry: unknown
//! sequences are swallowed, invalid UTF-8 becomes U+FFFD, and every
//! widget clamps to its rectangle.

pub mod input;
pub mod screen;
pub mod sys;
pub mod term;
pub mod theme;
pub mod widgets;

pub use input::{Key, KeyReader, Parser};
pub use screen::{render, Buffer, Cell};
pub use term::{Terminal, MIN_COLS, MIN_ROWS};
pub use theme::{Color, ColorMode, Theme};
pub use widgets::{ListItem, ListState, Rect, TextField};
