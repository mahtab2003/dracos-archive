//! `dractui-demo` — the Phase 8 M1 reference app + pty smoke test.
//!
//! A tiny list UI: title bar, five items, status bar. Up/Down (or
//! k/j) move the selection, `q` or Esc quits. After leaving the
//! terminal it prints `DEMO-QUIT-OK` and the selected item, so the
//! pty driver can verify the whole loop (enter, navigate, quit,
//! terminal restored) from the transcript alone.
//!
//! Later milestones copy this loop shape: enter -> build frame ->
//! render diff -> read keys with a timeout -> re-check the size.

use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{border, render_list, status_bar, ListItem, ListState, Rect};
use dractui::{KeyReader, Terminal};

const ITEMS: [&str; 5] = ["item 1", "item 2", "item 3", "item 4", "item 5"];

fn draw(buf: &mut Buffer, state: &mut ListState, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let title = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, title);
    buf.write_str(1, 0, "dractui demo — list", title);
    let list_rect = Rect::new(1, 2, w.saturating_sub(2), h.saturating_sub(4));
    border(
        buf,
        Rect::new(0, 1, w, h.saturating_sub(2)),
        Some("Items"),
        theme,
    );
    let items: Vec<ListItem> = ITEMS.iter().map(|l| ListItem::new(l)).collect();
    render_list(buf, list_rect, &items, state, theme);
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        "Up/Down move · q quits",
        "dractui 0.1.0",
        theme,
    );
}

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dractui-demo: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut state = ListState::default();
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dractui-demo: {e}");
            return 1;
        }
    };
    // The previous frame must have the same dimensions as the next
    // one (render asserts that); a resize rebuilds it blank, which
    // forces a full redraw.
    let mut prev = Buffer::blank(size.0, size.1);
    loop {
        let (cols, rows) = match term.size() {
            Ok(s) => s,
            Err(_) => size,
        };
        if (cols, rows) != size {
            // Resize: force a full redraw from a blank frame.
            size = (cols, rows);
            prev = Buffer::blank(cols, rows);
        }
        let mut next = Buffer::new(cols, rows);
        draw(&mut next, &mut state, &theme);
        let mut out = Vec::new();
        if let Err(e) = dractui::render(&mut out, &prev, &next, term.mode, None) {
            eprintln!("dractui-demo: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dractui-demo: write failed: {e}");
            return 1;
        }
        prev = next;
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dractui-demo: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            match key {
                Key::Char('q') | Key::Escape | Key::Ctrl('c') => {
                    term.leave();
                    println!("DEMO-QUIT-OK selected: {}", ITEMS[state.selected]);
                    return 0;
                }
                Key::Up | Key::Char('k') => state.up(),
                Key::Down | Key::Char('j') => state.down(ITEMS.len()),
                Key::Unknown => {}
                _ => {}
            }
        }
    }
}
