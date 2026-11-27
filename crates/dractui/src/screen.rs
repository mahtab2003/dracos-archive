//! Screen buffer + diff renderer: apps draw into a [`Buffer`] of
//! cells; [`render`] writes only the cells that changed since the
//! previous frame, with SGR sequences emitted only when the style
//! changes. A full redraw is forced after a resize.

use crate::theme::{Color, ColorMode};

/// One terminal cell: a character plus its style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell {
            ch: ' ',
            fg: Color::Default,
            bg: Color::Default,
            bold: false,
            underline: false,
            reverse: false,
        }
    }
}

impl Cell {
    pub fn new(ch: char, fg: Color, bg: Color) -> Cell {
        Cell {
            ch,
            fg,
            bg,
            bold: false,
            underline: false,
            reverse: false,
        }
    }

    pub fn with_bold(mut self) -> Cell {
        self.bold = true;
        self
    }

    pub fn with_reverse(mut self) -> Cell {
        self.reverse = true;
        self
    }

    pub fn with_underline(mut self) -> Cell {
        self.underline = true;
        self
    }

    /// The SGR parameters for this cell's style, given the colour mode.
    /// Empty when nothing differs from the terminal default (and in
    /// `NoColor` mode, always empty).
    pub fn sgr(&self, mode: ColorMode) -> String {
        if mode == ColorMode::NoColor {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.bold {
            parts.push("1".to_string());
        }
        if self.underline {
            parts.push("4".to_string());
        }
        if self.reverse {
            parts.push("7".to_string());
        }
        match mode {
            ColorMode::Ansi256 => {
                if let Some(n) = self.fg.ansi256() {
                    parts.push(format!("38;5;{n}"));
                }
                if let Some(n) = self.bg.ansi256() {
                    parts.push(format!("48;5;{n}"));
                }
            }
            ColorMode::Ansi16 => {
                if self.fg != Color::Default {
                    let n = self.fg.ansi16();
                    if n < 8 {
                        parts.push(format!("3{n}"));
                    } else {
                        parts.push(format!("9{}", n - 8));
                    }
                }
                if self.bg != Color::Default {
                    let n = self.bg.ansi16();
                    if n < 8 {
                        parts.push(format!("4{n}"));
                    } else {
                        parts.push(format!("10{}", n - 8));
                    }
                }
            }
            ColorMode::NoColor => {}
        }
        parts.join(";")
    }
}

/// A rectangular grid of cells an app draws into.
#[derive(Debug, Clone)]
pub struct Buffer {
    pub width: u16,
    pub height: u16,
    cells: Vec<Cell>,
}

impl Buffer {
    pub fn new(width: u16, height: u16) -> Buffer {
        Buffer {
            width,
            height,
            cells: vec![Cell::default(); width as usize * height as usize],
        }
    }

    pub fn blank(width: u16, height: u16) -> Buffer {
        Buffer::new(width, height)
    }

    fn idx(&self, x: u16, y: u16) -> Option<usize> {
        if x < self.width && y < self.height {
            Some(y as usize * self.width as usize + x as usize)
        } else {
            None
        }
    }

    pub fn set(&mut self, x: u16, y: u16, cell: Cell) {
        if let Some(i) = self.idx(x, y) {
            self.cells[i] = cell;
        }
    }

    pub fn get(&self, x: u16, y: u16) -> Option<Cell> {
        self.idx(x, y).map(|i| self.cells[i])
    }

    pub fn clear(&mut self) {
        for c in self.cells.iter_mut() {
            *c = Cell::default();
        }
    }

    /// Fill a rectangle with one cell (clipped to the buffer).
    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, cell: Cell) {
        for dy in 0..h {
            for dx in 0..w {
                self.set(x + dx, y + dy, cell);
            }
        }
    }

    /// Write a string starting at (x, y); stops at the buffer edge.
    /// Wide characters occupy one cell each (no wcwidth table in v1 —
    /// CJK text renders one cell per char, documented as a limit).
    pub fn write_str(&mut self, mut x: u16, y: u16, s: &str, style: Cell) {
        for ch in s.chars() {
            if x >= self.width {
                break;
            }
            let mut cell = style;
            cell.ch = ch;
            self.set(x, y, cell);
            x += 1;
        }
    }

    /// Write a string, truncated with `…` if it would overflow `max`
    /// columns starting at x.
    pub fn write_str_trunc(&mut self, x: u16, y: u16, s: &str, max: u16, style: Cell) {
        if max == 0 {
            return;
        }
        let count = s.chars().count();
        if count as u16 <= max {
            self.write_str(x, y, s, style);
        } else {
            let keep = (max - 1) as usize;
            let head: String = s.chars().take(keep).collect();
            self.write_str(x, y, &head, style);
            let mut cell = style;
            cell.ch = '…';
            self.set(x + keep as u16, y, cell);
        }
    }
}

/// Render the difference between `prev` and `next` to `out` as ANSI.
/// Both buffers must have the same dimensions. The output never
/// assumes a cursor position: every run of changed cells is preceded
/// by an absolute cursor move. A final SGR reset is emitted so the
/// shell prompt afterwards is unstyled.
///
/// `cursor`: where to park the hardware cursor afterwards
/// (`None` leaves it wherever the last write ended).
pub fn render(
    out: &mut dyn std::io::Write,
    prev: &Buffer,
    next: &Buffer,
    mode: ColorMode,
    cursor: Option<(u16, u16)>,
) -> std::io::Result<()> {
    assert_eq!(prev.width, next.width, "render: width mismatch");
    assert_eq!(prev.height, next.height, "render: height mismatch");
    let mut written = String::new();
    let mut cur_style: Option<String> = None;
    let mut cur_pos: Option<(u16, u16)> = None;
    for y in 0..next.height {
        for x in 0..next.width {
            let i = y as usize * next.width as usize + x as usize;
            if prev.cells[i] == next.cells[i] {
                continue;
            }
            let cell = next.cells[i];
            // Move the cursor when the next changed cell is not the
            // immediate successor of the last one written.
            let need_move = match cur_pos {
                Some((px, py)) => !(py == y && px + 1 == x),
                None => true,
            };
            if need_move {
                written.push_str(&format!("\x1b[{};{}H", y + 1, x + 1));
            }
            let sgr = cell.sgr(mode);
            if sgr.is_empty() {
                // Back to the terminal default: reset only if we
                // previously set a style (the terminal starts in
                // the default state, so the first default cell
                // needs no escape at all).
                if let Some(prev_sgr) = cur_style.as_deref() {
                    if !prev_sgr.is_empty() {
                        written.push_str("\x1b[0m");
                        cur_style = Some(String::new());
                    }
                }
            } else if cur_style.as_deref() != Some(sgr.as_str()) {
                written.push_str(&format!("\x1b[{sgr}m"));
                cur_style = Some(sgr);
            }
            written.push(cell.ch);
            cur_pos = Some((x, y));
        }
    }
    if cur_style.as_deref() != Some("") && cur_style.is_some() {
        written.push_str("\x1b[0m");
    }
    if let Some((cx, cy)) = cursor {
        written.push_str(&format!("\x1b[{};{}H", cy + 1, cx + 1));
    }
    out.write_all(written.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_buffers_render_nothing() {
        let a = Buffer::new(10, 3);
        let b = Buffer::new(10, 3);
        let mut out = Vec::new();
        render(&mut out, &a, &b, ColorMode::Ansi256, None).unwrap();
        assert!(out.is_empty(), "got {:?}", String::from_utf8_lossy(&out));
    }

    #[test]
    fn single_changed_cell_emits_move_and_char() {
        let prev = Buffer::new(10, 3);
        let mut next = Buffer::new(10, 3);
        next.set(2, 1, Cell::new('x', Color::Default, Color::Default));
        let mut out = Vec::new();
        render(&mut out, &prev, &next, ColorMode::Ansi256, None).unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "\x1b[2;3Hx");
    }

    #[test]
    fn style_change_emits_sgr_then_reset() {
        let prev = Buffer::new(4, 1);
        let mut next = Buffer::new(4, 1);
        next.set(
            0,
            0,
            Cell::new('a', Color::Ansi(196), Color::Default).with_bold(),
        );
        let mut out = Vec::new();
        render(&mut out, &prev, &next, ColorMode::Ansi256, None).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out),
            "\x1b[1;1H\x1b[1;38;5;196ma\x1b[0m"
        );
    }

    #[test]
    fn no_color_emits_no_sgr() {
        let prev = Buffer::new(4, 1);
        let mut next = Buffer::new(4, 1);
        next.set(
            0,
            0,
            Cell::new('a', Color::Ansi(196), Color::Default).with_bold(),
        );
        let mut out = Vec::new();
        render(&mut out, &prev, &next, ColorMode::NoColor, None).unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "\x1b[1;1Ha");
    }

    #[test]
    fn write_str_trunc_adds_ellipsis() {
        let mut b = Buffer::new(10, 1);
        let style = Cell::new(' ', Color::Default, Color::Default);
        b.write_str_trunc(0, 0, "hello world", 5, style);
        assert_eq!(b.get(0, 0).unwrap().ch, 'h');
        assert_eq!(b.get(3, 0).unwrap().ch, 'l');
        assert_eq!(b.get(4, 0).unwrap().ch, '…');
        assert_eq!(b.get(5, 0).unwrap().ch, ' ');
    }

    #[test]
    fn set_out_of_bounds_is_a_noop() {
        let mut b = Buffer::new(2, 2);
        b.set(5, 5, Cell::new('x', Color::Default, Color::Default));
        assert_eq!(b.get(5, 5), None);
        assert_eq!(b.get(0, 0).unwrap().ch, ' ');
    }
}
