//! Widgets: small stateful pieces apps compose into a screen.
//! Every widget renders into a [`Buffer`] inside a [`Rect`] and
//! clamps to it — a widget never writes outside its rectangle, and
//! rendering into a 0-width/0-height rectangle is a no-op, never a
//! panic. All geometry is `u16` and saturating.

use crate::screen::{Buffer, Cell};
use crate::theme::Theme;

/// A rectangle in terminal cells: (x, y) is the top-left cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn new(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect { x, y, w, h }
    }

    /// The rectangle shrunk by `n` cells on every side (0 if it
    /// would go negative — saturating, never panicking).
    pub fn inset(&self, n: u16) -> Rect {
        let x = self.x.saturating_add(n);
        let y = self.y.saturating_add(n);
        let w = self.w.saturating_sub(n * 2);
        let h = self.h.saturating_sub(n * 2);
        Rect { x, y, w, h }
    }

    /// The top `h` rows of this rectangle.
    pub fn top(&self, h: u16) -> Rect {
        Rect {
            h: h.min(self.h),
            ..*self
        }
    }

    /// Everything below the top `h` rows.
    pub fn below(&self, h: u16) -> Rect {
        let skip = h.min(self.h);
        Rect {
            x: self.x,
            y: self.y + skip,
            w: self.w,
            h: self.h - skip,
        }
    }

    /// A rectangle of size (w, h) centred inside this one.
    pub fn centred(&self, w: u16, h: u16) -> Rect {
        let w = w.min(self.w);
        let h = h.min(self.h);
        Rect {
            x: self.x + (self.w - w) / 2,
            y: self.y + (self.h - h) / 2,
            w,
            h,
        }
    }
}

/// Draw a single-line border around `rect` with an optional title.
/// Unicode box-drawing characters (the guest console and SSH
/// clients are UTF-8; see the design doc).
pub fn border(buf: &mut Buffer, rect: Rect, title: Option<&str>, theme: &Theme) {
    if rect.w < 2 || rect.h < 2 {
        return;
    }
    let style = Cell::new(' ', theme.border, theme.bg);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w - 1;
    let y1 = rect.y + rect.h - 1;
    for x in x0 + 1..x1 {
        buf.set(x, y0, Cell::new('─', theme.border, theme.bg));
        buf.set(x, y1, Cell::new('─', theme.border, theme.bg));
    }
    for y in y0 + 1..y1 {
        buf.set(x0, y, Cell::new('│', theme.border, theme.bg));
        buf.set(x1, y, Cell::new('│', theme.border, theme.bg));
    }
    buf.set(x0, y0, Cell::new('┌', theme.border, theme.bg));
    buf.set(x1, y0, Cell::new('┐', theme.border, theme.bg));
    buf.set(x0, y1, Cell::new('└', theme.border, theme.bg));
    buf.set(x1, y1, Cell::new('┘', theme.border, theme.bg));
    if let Some(t) = title {
        let mut title_style = style;
        title_style.fg = theme.fg;
        title_style.bold = true;
        buf.write_str_trunc(x0 + 2, y0, t, rect.w.saturating_sub(4), title_style);
    }
}

/// One row of a list: the label plus an optional right-aligned hint.
#[derive(Debug, Clone)]
pub struct ListItem {
    pub label: String,
    pub hint: Option<String>,
}

impl ListItem {
    pub fn new(label: &str) -> ListItem {
        ListItem {
            label: label.to_string(),
            hint: None,
        }
    }

    pub fn with_hint(label: &str, hint: &str) -> ListItem {
        ListItem {
            label: label.to_string(),
            hint: Some(hint.to_string()),
        }
    }
}

/// Selection + scroll state for a list. Navigation clamps; the
/// selected row is always scrolled into view by [`ensure_visible`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ListState {
    pub selected: usize,
    pub offset: usize,
}

impl ListState {
    pub fn up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn down(&mut self, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        if self.selected + 1 < len {
            self.selected += 1;
        }
    }

    pub fn home(&mut self) {
        self.selected = 0;
    }

    pub fn end(&mut self, len: usize) {
        self.selected = len.saturating_sub(1);
    }

    pub fn page_up(&mut self, page: usize) {
        self.selected = self.selected.saturating_sub(page.max(1));
    }

    pub fn page_down(&mut self, len: usize, page: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected + page.max(1)).min(len - 1);
    }

    /// Scroll `offset` so `selected` is visible in a `height`-row view.
    pub fn ensure_visible(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + height {
            self.offset = self.selected - height + 1;
        }
    }
}

/// Render a list into `rect`. The selected row uses the theme's
/// selection colours; a `>` marker marks it. Returns nothing — the
/// caller reads `state.selected`.
pub fn render_list(
    buf: &mut Buffer,
    rect: Rect,
    items: &[ListItem],
    state: &mut ListState,
    theme: &Theme,
) {
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    state.ensure_visible(rect.h as usize);
    let base = Cell::new(' ', theme.fg, theme.bg);
    for row in 0..rect.h as usize {
        let idx = state.offset + row;
        if idx >= items.len() {
            break;
        }
        let y = rect.y + row as u16;
        let selected = idx == state.selected;
        let cell = if selected {
            Cell::new(' ', theme.sel_fg, theme.sel_bg)
        } else {
            base
        };
        buf.fill_rect(rect.x, y, rect.w, 1, cell);
        let marker = if selected { ">" } else { " " };
        buf.write_str(rect.x, y, marker, cell);
        let label_w = rect.w.saturating_sub(2);
        buf.write_str_trunc(rect.x + 2, y, &items[idx].label, label_w, cell);
        if let Some(hint) = &items[idx].hint {
            let hint_cell = if selected {
                Cell::new(' ', theme.sel_fg, theme.sel_bg)
            } else {
                Cell::new(' ', theme.dim, theme.bg)
            };
            let hw = hint.chars().count() as u16;
            if hw + 1 < rect.w {
                buf.write_str(rect.x + rect.w - hw, y, hint, hint_cell);
            }
        }
    }
}

/// A single-line text field: insertion, cursor movement, deletion.
#[derive(Debug, Clone, Default)]
/// A single-line editable text field (Phase 8 M1). Text is stored
/// as `String`; `cursor` counts characters, never bytes. When
/// `masked` is set (Phase 8 M7, password entry) the rendered text
/// is `*` per character — the stored text is unchanged, and the
/// e2e transcript never carries a password.
pub struct TextField {
    pub text: String,
    /// Cursor position in *characters* (not bytes).
    pub cursor: usize,
    pub masked: bool,
}

impl TextField {
    pub fn new(text: &str) -> TextField {
        TextField {
            text: text.to_string(),
            cursor: text.chars().count(),
            masked: false,
        }
    }

    /// Render `*` per character instead of the text itself.
    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Clamp the cursor into the text. Navigation keeps it in range,
    /// but a caller that sets `cursor` directly must not corrupt
    /// the field — every mutating method clamps first.
    fn clamp_cursor(&mut self) {
        let len = self.len_chars();
        if self.cursor > len {
            self.cursor = len;
        }
    }

    pub fn insert(&mut self, ch: char) {
        self.clamp_cursor();
        let byte = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        self.text.insert(byte, ch);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor == 0 {
            return;
        }
        let byte = self
            .text
            .char_indices()
            .nth(self.cursor - 1)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let end = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        self.text.drain(byte..end);
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        self.clamp_cursor();
        if self.cursor >= self.len_chars() {
            return;
        }
        let byte = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        let end = self
            .text
            .char_indices()
            .nth(self.cursor + 1)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        self.text.drain(byte..end);
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        if self.cursor < self.len_chars() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.len_chars();
    }

    /// Render the field into `rect` (one row high). Returns the
    /// screen column of the cursor, for parking the hardware cursor.
    pub fn render(&self, buf: &mut Buffer, rect: Rect, theme: &Theme) -> u16 {
        if rect.w == 0 || rect.h == 0 {
            return rect.x;
        }
        // A direct `cursor` assignment past the end clamps here.
        let cursor = self.cursor.min(self.len_chars());
        let style = Cell::new(' ', theme.fg, theme.bg);
        buf.fill_rect(rect.x, rect.y, rect.w, 1, style);
        // Scroll horizontally so the cursor stays visible.
        let mut start = 0usize;
        if cursor as u16 >= rect.w {
            start = cursor - rect.w as usize + 1;
        }
        let visible: String = if self.masked {
            self.text
                .chars()
                .skip(start)
                .take(rect.w as usize)
                .map(|_| '*')
                .collect()
        } else {
            self.text
                .chars()
                .skip(start)
                .take(rect.w as usize)
                .collect()
        };
        buf.write_str(rect.x, rect.y, &visible, style);
        rect.x + (cursor - start) as u16
    }
}

/// Render a centred modal dialog with a title and body lines.
/// Returns the inner rectangle (for buttons / input). The caller
/// owns key handling (Y/N, Tab, Enter).
pub fn dialog(buf: &mut Buffer, screen: Rect, title: &str, body: &[&str], theme: &Theme) -> Rect {
    let bw = body.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u16;
    let w = (bw + 6).min(screen.w).max(10);
    let h = (body.len() as u16 + 4).min(screen.h).max(5);
    let outer = screen.centred(w, h);
    buf.fill_rect(
        outer.x,
        outer.y,
        outer.w,
        outer.h,
        Cell::new(' ', theme.fg, theme.bg),
    );
    border(buf, outer, Some(title), theme);
    let style = Cell::new(' ', theme.fg, theme.bg);
    for (i, line) in body.iter().enumerate() {
        if i as u16 + 2 >= outer.h {
            break;
        }
        buf.write_str(outer.x + 3, outer.y + 2 + i as u16, line, style);
    }
    outer.inset(1)
}

/// Render scrollable text lines into `rect` starting at `offset`.
/// Returns the number of lines (for clamping `offset`).
pub fn text_view(
    buf: &mut Buffer,
    rect: Rect,
    lines: &[String],
    offset: usize,
    theme: &Theme,
) -> usize {
    if rect.w == 0 || rect.h == 0 {
        return lines.len();
    }
    let style = Cell::new(' ', theme.fg, theme.bg);
    for row in 0..rect.h as usize {
        let idx = offset + row;
        if idx >= lines.len() {
            break;
        }
        buf.write_str_trunc(rect.x, rect.y + row as u16, &lines[idx], rect.w, style);
    }
    lines.len()
}

/// A one-row status bar: left text, right text, inverse video.
pub fn status_bar(buf: &mut Buffer, rect: Rect, left: &str, right: &str, theme: &Theme) {
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    let cell = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(rect.x, rect.y, rect.w, 1, cell);
    buf.write_str_trunc(rect.x + 1, rect.y, left, rect.w.saturating_sub(2), cell);
    let rw = right.chars().count() as u16;
    if rw + 1 < rect.w {
        buf.write_str(rect.x + rect.w - rw - 1, rect.y, right, cell);
    }
}

/// A horizontal progress bar: `[████░░░░] 42%`.
pub fn progress_bar(buf: &mut Buffer, rect: Rect, fraction: f32, theme: &Theme) {
    if rect.w < 8 || rect.h == 0 {
        return;
    }
    let f = fraction.clamp(0.0, 1.0);
    let inner = rect.w - 7; // "[...] " + pct text
    let filled = ((inner as f32) * f) as u16;
    let mut bar = String::from("[");
    for i in 0..inner {
        bar.push(if i < filled { '█' } else { '░' });
    }
    bar.push(']');
    let pct = format!(" {:>3}%", (f * 100.0) as u32);
    let style = Cell::new(' ', theme.accent, theme.bg);
    buf.write_str(rect.x, rect.y, &bar, style);
    buf.write_str(
        rect.x + inner + 2,
        rect.y,
        &pct,
        Cell::new(' ', theme.fg, theme.bg),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Buffer;

    fn theme() -> Theme {
        Theme::dark()
    }

    #[test]
    fn rect_inset_saturates() {
        let r = Rect::new(0, 0, 3, 3);
        assert_eq!(r.inset(2), Rect::new(2, 2, 0, 0));
        assert_eq!(r.inset(0), r);
    }

    #[test]
    fn rect_centred() {
        let screen = Rect::new(0, 0, 80, 24);
        assert_eq!(screen.centred(20, 6), Rect::new(30, 9, 20, 6));
        // Larger than the screen clamps to the screen.
        assert_eq!(screen.centred(100, 30), Rect::new(0, 0, 80, 24));
    }

    #[test]
    fn list_navigation_clamps() {
        let mut s = ListState::default();
        s.down(3);
        s.down(3);
        s.down(3);
        assert_eq!(s.selected, 2);
        s.up();
        assert_eq!(s.selected, 1);
        s.end(3);
        assert_eq!(s.selected, 2);
        s.home();
        assert_eq!(s.selected, 0);
        s.page_down(3, 10);
        assert_eq!(s.selected, 2);
        s.page_up(10);
        assert_eq!(s.selected, 0);
        // Empty list: nothing to select, no panic.
        let mut e = ListState::default();
        e.down(0);
        e.end(0);
        assert_eq!(e.selected, 0);
    }

    #[test]
    fn list_ensure_visible_scrolls() {
        let mut s = ListState {
            selected: 9,
            offset: 0,
        };
        s.ensure_visible(5);
        assert_eq!(s.offset, 5);
        s.selected = 2;
        s.ensure_visible(5);
        assert_eq!(s.offset, 2);
    }

    #[test]
    fn render_list_marks_selection() {
        let mut buf = Buffer::new(20, 3);
        let items = vec![ListItem::new("one"), ListItem::new("two")];
        let mut state = ListState {
            selected: 1,
            offset: 0,
        };
        render_list(
            &mut buf,
            Rect::new(0, 0, 20, 3),
            &items,
            &mut state,
            &theme(),
        );
        assert_eq!(buf.get(0, 1).unwrap().ch, '>');
        assert_eq!(buf.get(0, 0).unwrap().ch, ' ');
        assert_eq!(buf.get(0, 1).unwrap().bg, theme().sel_bg);
    }

    #[test]
    fn text_field_editing() {
        let mut f = TextField::new("ab");
        f.insert('c');
        assert_eq!(f.text, "abc");
        f.left();
        f.backspace();
        assert_eq!(f.text, "ac");
        assert_eq!(f.cursor, 1);
        f.delete();
        assert_eq!(f.text, "a");
        f.home();
        f.insert('z');
        assert_eq!(f.text, "za");
        // Multi-byte chars count as one cursor step.
        let mut g = TextField::new("é");
        assert_eq!(g.len_chars(), 1);
        g.backspace();
        assert_eq!(g.text, "");
    }

    #[test]
    fn border_on_tiny_rect_is_noop() {
        let mut buf = Buffer::new(5, 5);
        border(&mut buf, Rect::new(0, 0, 1, 1), None, &theme());
        assert_eq!(buf.get(0, 0).unwrap().ch, ' ');
    }

    #[test]
    fn dialog_returns_inner_rect() {
        let mut buf = Buffer::new(80, 24);
        let inner = dialog(
            &mut buf,
            Rect::new(0, 0, 80, 24),
            "Confirm",
            &["Delete this file?"],
            &theme(),
        );
        assert!(inner.w > 0 && inner.h > 0);
        // The border corner is drawn.
        let outer = Rect::new(0, 0, 80, 24).centred(inner.w + 2, inner.h + 2);
        assert_eq!(buf.get(outer.x, outer.y).unwrap().ch, '┌');
    }

    #[test]
    fn progress_bar_clamps() {
        let mut buf = Buffer::new(20, 1);
        progress_bar(&mut buf, Rect::new(0, 0, 20, 1), 1.5, &theme());
        assert_eq!(buf.get(0, 0).unwrap().ch, '[');
        let mut buf2 = Buffer::new(20, 1);
        progress_bar(&mut buf2, Rect::new(0, 0, 20, 1), -0.5, &theme());
        assert_eq!(buf2.get(0, 0).unwrap().ch, '[');
    }

    #[test]
    fn masked_field_renders_stars_not_text() {
        let mut buf = Buffer::new(10, 1);
        let mut f = TextField::new("secret");
        f.set_masked(true);
        f.render(&mut buf, Rect::new(0, 0, 10, 1), &theme());
        let row: String = (0..6).map(|x| buf.get(x, 0).unwrap().ch).collect();
        assert_eq!(row, "******");
        // The stored text is unchanged (the value still submits).
        assert_eq!(f.text, "secret");
        // Unmasked renders the text itself.
        let mut buf2 = Buffer::new(10, 1);
        let g = TextField::new("secret");
        g.render(&mut buf2, Rect::new(0, 0, 10, 1), &theme());
        let row2: String = (0..6).map(|x| buf2.get(x, 0).unwrap().ch).collect();
        assert_eq!(row2, "secret");
    }

    #[test]
    fn widgets_survive_zero_rects() {
        let mut buf = Buffer::new(10, 10);
        let mut state = ListState::default();
        render_list(&mut buf, Rect::new(0, 0, 0, 0), &[], &mut state, &theme());
        text_view(&mut buf, Rect::new(0, 0, 0, 0), &[], 0, &theme());
        status_bar(&mut buf, Rect::new(0, 0, 0, 0), "a", "b", &theme());
        progress_bar(&mut buf, Rect::new(0, 0, 0, 0), 0.5, &theme());
        let f = TextField::new("x");
        f.render(&mut buf, Rect::new(0, 0, 0, 0), &theme());
    }
}
