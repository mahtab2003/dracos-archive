//! `dracedit` — the dracOS text editor (Phase 8 M3).
//!
//! Open/save/save-as, cursor + scrolling, search (Ctrl+F, then
//! Ctrl+N next / Ctrl+P previous), line numbers, undo (Ctrl+Z,
//! bounded), read-only mode (banner, save refuses), help (Ctrl+H),
//! quit (Ctrl+Q, confirms when there are unsaved changes).
//! Ctrl+S saves; Ctrl+W is save-as. Tab inserts a literal tab
//! (shown expanded). No syntax highlighting in v1.
//!
//! After quitting it prints `EDIT-QUIT-OK <path>` so the pty
//! driver can verify the loop from the transcript alone.

use dracedit::Editor;
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{dialog, status_bar, Rect, TextField};
use dractui::{KeyReader, Terminal};
use std::path::PathBuf;

/// How a tab is displayed (the buffer keeps the literal tab).
const TAB_WIDTH: usize = 4;

enum Mode {
    Edit,
    Search(TextField),
    SaveAs(TextField),
    ConfirmQuit,
    Help,
    Message,
}

struct App {
    ed: Editor,
    mode: Mode,
    flash: Option<String>,
}

impl App {
    fn new(ed: Editor) -> App {
        App {
            ed,
            mode: Mode::Edit,
            flash: None,
        }
    }

    fn status_left(&self) -> String {
        let mut s = String::new();
        if self.ed.read_only {
            s.push_str("READ-ONLY ");
        }
        if self.ed.dirty {
            s.push_str("[modified] ");
        }
        s.push_str(&self.ed.path.display().to_string());
        if let Some(m) = &self.flash {
            s.push_str(" — ");
            s.push_str(m);
        }
        s
    }

    fn status_right(&self) -> String {
        format!(
            "Ln {}, Col {} · {} lines",
            self.ed.line + 1,
            self.ed.col + 1,
            self.ed.line_count()
        )
    }

    fn save(&mut self) {
        match self.ed.save() {
            Ok(()) => self.flash = Some("saved".to_string()),
            Err(e) => {
                self.flash = Some(format!("save failed: {e}"));
                self.mode = Mode::Message;
            }
        }
    }
}

/// Expand tabs for display (one tab = TAB_WIDTH spaces, not
/// tab-stop aligned — v1 rendering).
fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        if ch == '\t' {
            for _ in 0..TAB_WIDTH {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let gutter = (app.ed.line_count().to_string().len() + 1) as u16;
    let view_h = h.saturating_sub(2);
    app.ed.ensure_visible(view_h as usize);
    // Title bar: path + state.
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    buf.write_str_trunc(
        1,
        0,
        &format!("dracedit — {}", app.ed.path.display()),
        w.saturating_sub(2),
        bar,
    );
    // Text area with line numbers.
    let dim = Cell::new(' ', theme.dim, theme.bg);
    let fg = Cell::new(' ', theme.fg, theme.bg);
    for row in 0..view_h {
        let line_no = app.ed.top + row as usize;
        if line_no >= app.ed.line_count() {
            break;
        }
        let y = 1 + row;
        // Gutter: right-aligned line number.
        let num = format!("{:>width$} ", line_no + 1, width = gutter as usize - 1);
        buf.write_str(0, y, &num, dim);
        let text = expand_tabs(&app.ed.lines[line_no]);
        let shown: String = text
            .chars()
            .take((w.saturating_sub(gutter)) as usize)
            .collect();
        buf.write_str(gutter, y, &shown, fg);
    }
    // Status bar.
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &app.status_left(),
        &app.status_right(),
        theme,
    );
    // Editor cursor: the cell under the cursor is drawn inverted
    // (the framework hides the hardware cursor, so the buffer
    // carries it). Tabs before the cursor count TAB_WIDTH cells.
    if matches!(app.mode, Mode::Edit) {
        let vis_row = (app.ed.line - app.ed.top) as u16;
        if vis_row < view_h {
            let mut cells: u16 = 0;
            for ch in app.ed.lines[app.ed.line].chars().take(app.ed.col) {
                cells += if ch == '\t' { TAB_WIDTH as u16 } else { 1 };
            }
            let cx = gutter + cells;
            let cy = 1 + vis_row;
            let ch = buf.get(cx, cy).map(|c| c.ch).unwrap_or(' ');
            buf.set(cx, cy, Cell::new(ch, theme.sel_fg, theme.sel_bg));
        }
    }
    // Overlays.
    let flash_msg = app.flash.clone().unwrap_or_default();
    let path_str = app.ed.path.display().to_string();
    match &mut app.mode {
        Mode::Search(field) => {
            let inner = dialog(buf, Rect::new(0, 0, w, h), "Find", &["Search for:"], theme);
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::SaveAs(field) => {
            let inner = dialog(buf, Rect::new(0, 0, w, h), "Save as", &["Save to:"], theme);
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::ConfirmQuit => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Unsaved changes",
                &[
                    &format!("{} has unsaved changes.", path_str),
                    "Press y to quit without saving, any other key cancels.",
                ],
                theme,
            );
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracedit",
                &[
                    "Arrows, Home/End, PgUp/PgDn . move cursor",
                    "Ctrl+S ...................... save",
                    "Ctrl+W ...................... save as",
                    "Ctrl+Q, Ctrl+C .............. quit",
                    "Ctrl+F ...................... search",
                    "Ctrl+N / Ctrl+P ............. next / previous match",
                    "Ctrl+Z ...................... undo",
                    "Ctrl+H ...................... this help",
                ],
                theme,
            );
        }
        Mode::Message => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "dracedit",
                &[&flash_msg, "Press any key."],
                theme,
            );
        }
        Mode::Edit => {}
    }
}

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracedit 0.1.0 — dracOS text editor");
        println!("usage: dracedit [file]");
        println!("  Edit with arrows, Ctrl+S saves, Ctrl+Q quits. See Ctrl+H inside the app.");
        return 0;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracedit 0.1.0");
        return 0;
    }
    let path = match args.get(1) {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!("dracedit: usage: dracedit [file]");
            return 1;
        }
    };
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever the file argument is (a directory argument
    // must not shadow the refusal with "Is a directory"). This is
    // the dracfm-tui order. `Terminal` restores termios on drop, so
    // a load failure after a successful enter still leaves the
    // terminal clean.
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracedit: {e}");
            return 1;
        }
    };
    let ed = match Editor::load(&path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("dracedit: cannot open {}: {e}", path.display());
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(ed);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracedit: {e}");
            return 1;
        }
    };
    let mut prev = Buffer::blank(size.0, size.1);
    loop {
        let (cols, rows) = match term.size() {
            Ok(s) => s,
            Err(_) => size,
        };
        if (cols, rows) != size {
            size = (cols, rows);
            prev = Buffer::blank(cols, rows);
        }
        let mut next = Buffer::new(cols, rows);
        draw(&mut next, &mut app, &theme);
        let mut out = Vec::new();
        if let Err(e) = dractui::render(&mut out, &prev, &next, term.mode, None) {
            eprintln!("dracedit: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracedit: write failed: {e}");
            return 1;
        }
        prev = next;
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracedit: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            let mode = std::mem::replace(&mut app.mode, Mode::Edit);
            match mode {
                Mode::Edit => match key {
                    Key::Ctrl('q') | Key::Ctrl('c') => {
                        if app.ed.dirty {
                            app.mode = Mode::ConfirmQuit;
                        } else {
                            let path = app.ed.path.clone();
                            term.leave();
                            println!("EDIT-QUIT-OK {}", path.display());
                            return 0;
                        }
                    }
                    Key::Ctrl('s') => {
                        app.save();
                    }
                    Key::Ctrl('w') => {
                        let cur = app.ed.path.display().to_string();
                        app.mode = Mode::SaveAs(TextField::new(&cur));
                    }
                    Key::Ctrl('f') => {
                        let cur = app.ed.last_query.clone().unwrap_or_default();
                        app.mode = Mode::Search(TextField::new(&cur));
                    }
                    Key::Ctrl('n') => {
                        if app.ed.last_query.is_some() {
                            match app.ed.find_next(true) {
                                Some(_) => {}
                                None => {
                                    app.flash = Some("not found".to_string());
                                }
                            }
                        }
                    }
                    Key::Ctrl('p') => {
                        if app.ed.last_query.is_some() {
                            match app.ed.find_next(false) {
                                Some(_) => {}
                                None => {
                                    app.flash = Some("not found".to_string());
                                }
                            }
                        }
                    }
                    Key::Ctrl('z') => {
                        if !app.ed.undo() {
                            app.flash = Some("nothing to undo".to_string());
                        }
                    }
                    Key::Ctrl('h') => app.mode = Mode::Help,
                    Key::Up => app.ed.move_up(),
                    Key::Down => app.ed.move_down(),
                    Key::Left => app.ed.move_left(),
                    Key::Right => app.ed.move_right(),
                    Key::Home => app.ed.move_home(),
                    Key::End => app.ed.move_end(),
                    Key::PageUp => app.ed.page_up(10),
                    Key::PageDown => app.ed.page_down(10),
                    Key::Enter => app.ed.insert_newline(),
                    Key::Backspace => app.ed.backspace(),
                    Key::Delete => app.ed.delete(),
                    Key::Char('\t') => app.ed.insert_char('\t'),
                    Key::Char(c) => app.ed.insert_char(c),
                    Key::Tab => app.ed.insert_char('\t'),
                    _ => {}
                },
                Mode::Search(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let q = field.text.trim().to_string();
                        app.mode = Mode::Edit;
                        if !q.is_empty() {
                            match app.ed.find(&q, true) {
                                Some(_) => {}
                                None => {
                                    // A modal message, not just a
                                    // status flash: the next keypress
                                    // must dismiss it, never land in
                                    // the buffer as typed text.
                                    app.flash = Some(format!("not found: {q}"));
                                    app.mode = Mode::Message;
                                }
                            }
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::Search(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::Search(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::Search(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::Search(field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::Search(field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::Search(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::Search(field);
                    }
                    _ => {
                        app.mode = Mode::Search(field);
                    }
                },
                Mode::SaveAs(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let text = field.text.trim().to_string();
                        app.mode = Mode::Edit;
                        if !text.is_empty() {
                            let target = PathBuf::from(&text);
                            match app.ed.save_to(&target) {
                                Ok(()) => {
                                    app.flash = Some(format!("saved as {}", target.display()));
                                }
                                Err(e) => {
                                    app.flash = Some(format!("save failed: {e}"));
                                    app.mode = Mode::Message;
                                }
                            }
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::SaveAs(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::SaveAs(field);
                    }
                    _ => {
                        app.mode = Mode::SaveAs(field);
                    }
                },
                Mode::ConfirmQuit => match key {
                    Key::Char('y') | Key::Char('Y') => {
                        let path = app.ed.path.clone();
                        term.leave();
                        println!("EDIT-QUIT-OK {}", path.display());
                        return 0;
                    }
                    _ => app.mode = Mode::Edit,
                },
                Mode::Help => {
                    app.mode = Mode::Edit;
                }
                Mode::Message => {
                    app.mode = Mode::Edit;
                }
            }
        }
    }
}
