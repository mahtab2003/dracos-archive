//! `dracfm-tui` — the dracOS file manager (Phase 8 M2).
//!
//! Two-pane browser: directory list on the left, preview/status
//! on the right. Navigate with arrows (or k/j), Enter opens a
//! directory or a text file in `dracedit`, Backspace goes to the
//! parent. `m` mkdir, `r` rename, `c` copy, `x` move, `d` delete
//! (Y/N for a file or empty directory; type `yes` for a
//! non-empty directory — a single keypress must never wipe a
//! tree), `h` toggles hidden files, `s` cycles the sort,
//! `g` goes to a path, `?` shows help, `q` quits.
//!
//! Symlink loops are refused with a message, never followed.
//! After quitting it prints `FM-QUIT-OK <cwd>` so the pty
//! driver can verify the loop from the transcript alone.

use dracfm_tui::{
    copy_entry, create_dir, delete_entry, dir_size, format_mode, format_mtime, format_size,
    group_name, is_text_file, list_dir, owner_name, preview_lines, rename_entry, would_loop, Entry,
    SortKey,
};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    border, dialog, render_list, status_bar, text_view, ListItem, ListState, Rect, TextField,
};
use dractui::{KeyReader, Terminal};
use std::path::{Path, PathBuf};

/// Entries counted before the UI gives up on a huge tree.
const USAGE_CAP: usize = 100_000;

enum Mode {
    Browse,
    Prompt(PromptKind, TextField),
    ConfirmDelete,
    ConfirmYes(TextField),
    Help,
    Message,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    Mkdir,
    Rename,
    Copy,
    Move,
    Goto,
}

impl PromptKind {
    fn title(self) -> &'static str {
        match self {
            PromptKind::Mkdir => "New directory",
            PromptKind::Rename => "Rename to",
            PromptKind::Copy => "Copy to",
            PromptKind::Move => "Move to",
            PromptKind::Goto => "Go to path",
        }
    }
}

struct App {
    cwd: PathBuf,
    entries: Vec<Entry>,
    skipped: usize,
    list: ListState,
    show_hidden: bool,
    sort: SortKey,
    usage: (u64, bool, usize), // bytes, capped, entries counted
    mode: Mode,
    flash: Option<String>,
}

impl App {
    fn new(start: PathBuf) -> App {
        let mut app = App {
            cwd: start,
            entries: Vec::new(),
            skipped: 0,
            list: ListState::default(),
            show_hidden: false,
            sort: SortKey::Name,
            usage: (0, false, 0),
            mode: Mode::Browse,
            flash: None,
        };
        app.refresh();
        app
    }

    /// Re-list the current directory and recompute its usage.
    /// A listing failure keeps the old entries and flashes the
    /// error — the UI must never go blank on a bad directory.
    fn refresh(&mut self) {
        match list_dir(&self.cwd, self.show_hidden, self.sort) {
            Ok((entries, skipped)) => {
                self.entries = entries;
                self.skipped = skipped;
                if self.list.selected >= self.entries.len() {
                    self.list.selected = self.entries.len().saturating_sub(1);
                }
            }
            Err(e) => {
                self.flash = Some(format!("cannot list {}: {e}", self.cwd.display()));
            }
        }
        self.usage = dir_size(&self.cwd, USAGE_CAP);
    }

    fn selected(&self) -> Option<&Entry> {
        self.entries.get(self.list.selected)
    }

    /// Canonical ancestor chain of the cwd, root first (the cwd
    /// itself included). Used for the symlink-loop check.
    fn ancestors(&self) -> Vec<(u64, u64)> {
        let mut chain = Vec::new();
        let mut dir: Option<PathBuf> = Some(self.cwd.clone());
        while let Some(d) = dir {
            if let Some(id) = dracfm_tui::identity(&d) {
                chain.push(id);
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
        chain.reverse();
        chain
    }

    fn enter_dir(&mut self, target: PathBuf, name: String) {
        let ancestors = self.ancestors();
        if would_loop(&target, &ancestors) {
            self.flash = Some(format!(
                "symlink loop: {} points back into {}",
                name,
                self.cwd.display()
            ));
            self.mode = Mode::Message;
            return;
        }
        let canon = std::fs::canonicalize(&target).unwrap_or(target);
        self.goto_dir(canon);
    }

    /// Change directory without a loop check: used for `g` (go to
    /// path), where the target may legitimately be an ancestor of
    /// the current directory — that is not a loop, only entering
    /// a *child* that resolves to an ancestor is.
    fn goto_dir(&mut self, canon: PathBuf) {
        self.cwd = canon;
        self.list = ListState::default();
        self.refresh();
    }

    fn go_parent(&mut self) {
        let Some(parent) = self.cwd.parent().map(|p| p.to_path_buf()) else {
            return;
        };
        let came_from = self
            .cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.cwd = parent;
        self.refresh();
        // Re-select the directory we came from.
        if let Some(name) = came_from {
            if let Some(idx) = self.entries.iter().position(|e| e.name == name) {
                self.list.selected = idx;
            }
        }
    }
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    // Title bar: current path.
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    buf.write_str_trunc(
        1,
        0,
        &format!("dracfm — {}", app.cwd.display()),
        w.saturating_sub(2),
        bar,
    );
    // Two panes: list (left, ~2/3) and preview (right, ~1/3).
    let main_h = h.saturating_sub(2);
    let list_w = (w * 2 / 3).max(20);
    let list_rect = Rect::new(0, 1, list_w, main_h);
    let prev_rect = Rect::new(list_w, 1, w.saturating_sub(list_w), main_h);
    border(
        buf,
        list_rect,
        Some(&format!("Files ({})", app.entries.len())),
        theme,
    );
    border(buf, prev_rect, Some("Preview"), theme);
    let items: Vec<ListItem> = app
        .entries
        .iter()
        .map(|e| ListItem::with_hint(&e.label(), &e.hint()))
        .collect();
    render_list(buf, list_rect.inset(1), &items, &mut app.list, theme);
    draw_preview(buf, prev_rect.inset(1), app, theme);
    // Status bar: flash message wins over the key hints.
    let left = match &app.flash {
        Some(m) => m.clone(),
        None => "↑↓ move · Enter open · m mkdir · r rename · c copy · x move · d delete · ? help · q quit"
            .to_string(),
    };
    let usage = if app.usage.1 {
        format!("> {} (capped)", format_size(app.usage.0))
    } else {
        format_size(app.usage.0)
    };
    let right = format!(
        "{} items · {} · sort:{} · hidden:{}",
        app.entries.len(),
        usage,
        app.sort.label(),
        if app.show_hidden { "on" } else { "off" }
    );
    status_bar(buf, Rect::new(0, h - 1, w, 1), &left, &right, theme);
    // Overlays. The selected name and flash text are read before
    // the mode match: matching on &mut app.mode borrows the mode,
    // so app.selected()/app.flash cannot be called inside it.
    let sel_name = app.selected().map(|e| e.label()).unwrap_or_default();
    let flash_msg = app.flash.clone().unwrap_or_default();
    match &mut app.mode {
        Mode::Prompt(kind, field) => {
            let title = kind.title();
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                title,
                &[&format!("{title}:")],
                theme,
            );
            // Body line sits at inner.y + 1; the field goes below it.
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::ConfirmDelete => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Delete",
                &[
                    &format!("Delete {sel_name}?"),
                    "Press y to delete, any other key cancels.",
                ],
                theme,
            );
        }
        Mode::ConfirmYes(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Delete directory",
                &[
                    &format!("{sel_name} is not empty."),
                    "Type yes and press Enter to delete it.",
                ],
                theme,
            );
            // Two body lines sit at inner.y + 1/+ 2; field below them.
            field.render(buf, Rect::new(inner.x, inner.y + 3, inner.w, 1), theme);
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracfm",
                &[
                    "Up/Down, k/j .... move selection",
                    "Enter, Right ...... enter dir / open text file",
                    "Left, Backspace ... parent directory",
                    "m ................. new directory",
                    "r ................. rename",
                    "c ................. copy",
                    "x ................. move",
                    "d ................. delete (yes to confirm a tree)",
                    "h ................. toggle hidden files",
                    "s ................. cycle sort (name/size/time)",
                    "g ................. go to path",
                    "? ................. this help",
                    "q, Esc ............ quit",
                ],
                theme,
            );
        }
        Mode::Message => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "dracfm",
                &[&flash_msg, "Press any key."],
                theme,
            );
        }
        Mode::Browse => {}
    }
}

fn draw_preview(buf: &mut Buffer, rect: Rect, app: &App, theme: &Theme) {
    let Some(e) = app.selected() else {
        let dim = Cell::new(' ', theme.dim, theme.bg);
        buf.write_str_trunc(rect.x, rect.y, "(empty directory)", rect.w, dim);
        return;
    };
    let mut lines: Vec<String> = vec![
        format!("{} {}", e.kind_letter(), e.name),
        format!("size: {}", e.hint()),
        format!("mode: {} {}", e.kind_letter(), format_mode(e.mode)),
        format!("owner: {}:{}", owner_name(e.uid), group_name(e.gid)),
        format!("modified: {}", format_mtime(e.mtime)),
    ];
    if let Some(t) = &e.link_target {
        lines.push(format!("-> {}", t.display()));
    }
    if e.is_dir && !e.is_symlink {
        lines.push(String::new());
        match list_dir(&e.path, false, SortKey::Name) {
            Ok((children, _)) => {
                for c in children.iter().take(8) {
                    lines.push(c.label());
                }
                if children.len() > 8 {
                    lines.push(format!("... ({} more)", children.len() - 8));
                }
                if children.is_empty() {
                    lines.push("(empty)".to_string());
                }
            }
            Err(_) => lines.push("(unreadable)".to_string()),
        }
    } else if is_text_file(&e.path) {
        lines.push(String::new());
        lines.extend(preview_lines(
            &e.path,
            rect.h.saturating_sub(lines.len() as u16 + 1) as usize,
        ));
    } else {
        lines.push(String::new());
        lines.push("(binary file — not previewed)".to_string());
    }
    text_view(buf, rect, &lines, 0, theme);
}

/// Run the editor on `path`: leave the TUI, run `dracedit`,
/// re-enter the TUI. Returns false when dracedit is not
/// installed (the caller shows a message instead of crashing).
fn open_in_editor(term: &mut Terminal, path: &Path) -> bool {
    term.leave();
    let ran = std::process::Command::new("dracedit").arg(path).status();
    match ran {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true, // Ran (or failed) — not a missing binary.
    }
}

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracfm-tui 0.1.0 — dracOS file manager");
        println!("usage: dracfm-tui [directory]");
        println!("  Browse with arrows, Enter opens, q quits. See ? inside the app.");
        return 0;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracfm-tui 0.1.0");
        return 0;
    }
    let start = match args.get(1) {
        Some(d) => PathBuf::from(d),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
    };
    let start = match std::fs::canonicalize(&start) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracfm-tui: cannot open {}: {e}", start.display());
            return 1;
        }
    };
    if !start.is_dir() {
        eprintln!("dracfm-tui: {} is not a directory", start.display());
        return 1;
    }
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracfm-tui: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(start);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracfm-tui: {e}");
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
            eprintln!("dracfm-tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracfm-tui: write failed: {e}");
            return 1;
        }
        prev = next;
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracfm-tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            // A flash message is cleared by the next real keypress.
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            // Take the mode out so the arms can call &mut self
            // methods on the app (matching on &mut app.mode would
            // borrow app.mode for the whole match and forbid that).
            // Arms that stay in a dialog put the mode back; the
            // replace default is Browse.
            let mode = std::mem::replace(&mut app.mode, Mode::Browse);
            match mode {
                Mode::Browse => match key {
                    Key::Char('q') | Key::Escape | Key::Ctrl('c') => {
                        let cwd = app.cwd.clone();
                        term.leave();
                        println!("FM-QUIT-OK {}", cwd.display());
                        return 0;
                    }
                    Key::Up | Key::Char('k') => app.list.up(),
                    Key::Down | Key::Char('j') => app.list.down(app.entries.len()),
                    Key::PageUp => app.list.page_up(10),
                    Key::PageDown => app.list.page_down(app.entries.len(), 10),
                    Key::Home => app.list.home(),
                    Key::End => app.list.end(app.entries.len()),
                    Key::Char('h') => {
                        app.show_hidden = !app.show_hidden;
                        app.refresh();
                    }
                    Key::Char('s') => {
                        app.sort = app.sort.next();
                        app.refresh();
                    }
                    Key::Char('?') => app.mode = Mode::Help,
                    Key::Char('m') => {
                        app.mode = Mode::Prompt(PromptKind::Mkdir, TextField::new(""));
                    }
                    Key::Char('r') => {
                        if let Some(e) = app.selected() {
                            let cur = e.name.clone();
                            app.mode = Mode::Prompt(PromptKind::Rename, TextField::new(&cur));
                        }
                    }
                    Key::Char('c') => {
                        if let Some(e) = app.selected() {
                            let cur = e.name.clone();
                            app.mode = Mode::Prompt(PromptKind::Copy, TextField::new(&cur));
                        }
                    }
                    Key::Char('x') => {
                        if let Some(e) = app.selected() {
                            let cur = e.name.clone();
                            app.mode = Mode::Prompt(PromptKind::Move, TextField::new(&cur));
                        }
                    }
                    Key::Char('g') => {
                        let cur = app.cwd.display().to_string();
                        app.mode = Mode::Prompt(PromptKind::Goto, TextField::new(&cur));
                    }
                    Key::Char('d') => {
                        if let Some(e) = app.selected() {
                            let nonempty = e.is_dir
                                && !e.is_symlink
                                && std::fs::read_dir(&e.path)
                                    .map(|mut r| r.next().is_some())
                                    .unwrap_or(false);
                            app.mode = if nonempty {
                                Mode::ConfirmYes(TextField::new(""))
                            } else {
                                Mode::ConfirmDelete
                            };
                        }
                    }
                    Key::Left | Key::Backspace => app.go_parent(),
                    Key::Enter | Key::Right => {
                        if let Some(e) = app.selected().cloned() {
                            let is_dir = if e.is_symlink {
                                std::fs::metadata(&e.path)
                                    .map(|m| m.is_dir())
                                    .unwrap_or(false)
                            } else {
                                e.is_dir
                            };
                            if is_dir {
                                app.enter_dir(e.path.clone(), e.name.clone());
                            } else if is_text_file(&e.path) {
                                if open_in_editor(&mut term, &e.path) {
                                    // Re-enter the TUI after the editor exits.
                                    match Terminal::enter() {
                                        Ok(t) => {
                                            term = t;
                                            size = term.size().unwrap_or(size);
                                            prev = Buffer::blank(size.0, size.1);
                                            app.refresh();
                                        }
                                        Err(err) => {
                                            eprintln!(
                                                "dracfm-tui: cannot re-enter terminal: {err}"
                                            );
                                            return 1;
                                        }
                                    }
                                } else {
                                    app.flash =
                                        Some("dracedit is not installed (Phase 8 M3)".to_string());
                                    app.mode = Mode::Message;
                                }
                            } else {
                                app.flash = Some(format!("{} is not a text file", e.name));
                                app.mode = Mode::Message;
                            }
                        }
                    }
                    _ => {}
                },
                Mode::Prompt(kind, mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let text = field.text.trim().to_string();
                        app.mode = Mode::Browse;
                        if text.is_empty() {
                            continue;
                        }
                        match kind {
                            PromptKind::Mkdir => match create_dir(&app.cwd.join(&text)) {
                                Ok(()) => {
                                    app.flash = Some(format!("created {text}"));
                                    app.refresh();
                                }
                                Err(e) => {
                                    app.flash = Some(format!("mkdir failed: {e}"));
                                    app.mode = Mode::Message;
                                }
                            },
                            PromptKind::Rename => {
                                if let Some(e) = app.selected().cloned() {
                                    let to = app.cwd.join(&text);
                                    match rename_entry(&e.path, &to) {
                                        Ok(()) => {
                                            app.flash = Some(format!("renamed to {text}"));
                                            app.refresh();
                                        }
                                        Err(err) => {
                                            app.flash = Some(format!("rename failed: {err}"));
                                            app.mode = Mode::Message;
                                        }
                                    }
                                }
                            }
                            PromptKind::Copy => {
                                if let Some(e) = app.selected().cloned() {
                                    let to = app.cwd.join(&text);
                                    match copy_entry(&e.path, &to) {
                                        Ok(s) => {
                                            app.flash = Some(format!(
                                                "copied to {text} ({} files, {} dirs)",
                                                s.files, s.dirs
                                            ));
                                            app.refresh();
                                        }
                                        Err(err) => {
                                            app.flash = Some(format!("copy failed: {err}"));
                                            app.mode = Mode::Message;
                                        }
                                    }
                                }
                            }
                            PromptKind::Move => {
                                if let Some(e) = app.selected().cloned() {
                                    let to = app.cwd.join(&text);
                                    match dracfm_tui::move_entry(&e.path, &to) {
                                        Ok(_) => {
                                            app.flash = Some(format!("moved to {text}"));
                                            app.refresh();
                                        }
                                        Err(err) => {
                                            app.flash = Some(format!("move failed: {err}"));
                                            app.mode = Mode::Message;
                                        }
                                    }
                                }
                            }
                            PromptKind::Goto => {
                                let target = PathBuf::from(&text);
                                match std::fs::canonicalize(&target) {
                                    Ok(canon) if canon.is_dir() => {
                                        app.goto_dir(canon);
                                    }
                                    Ok(_) => {
                                        app.flash = Some(format!("{text} is not a directory"));
                                        app.mode = Mode::Message;
                                    }
                                    Err(e) => {
                                        app.flash = Some(format!("cannot go to {text}: {e}"));
                                        app.mode = Mode::Message;
                                    }
                                }
                            }
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::Prompt(kind, field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::Prompt(kind, field);
                    }
                    _ => {
                        app.mode = Mode::Prompt(kind, field);
                    }
                },
                Mode::ConfirmDelete => match key {
                    Key::Char('y') | Key::Char('Y') => {
                        if let Some(e) = app.selected().cloned() {
                            match delete_entry(&e.path, false) {
                                Ok(()) => {
                                    app.flash = Some(format!("deleted {}", e.name));
                                }
                                Err(err) => {
                                    app.flash = Some(format!("delete failed: {err}"));
                                }
                            }
                        }
                        app.mode = Mode::Browse;
                        app.refresh();
                    }
                    _ => app.mode = Mode::Browse,
                },
                Mode::ConfirmYes(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let typed = field.text.clone();
                        if typed == "yes" {
                            if let Some(e) = app.selected().cloned() {
                                match delete_entry(&e.path, true) {
                                    Ok(()) => {
                                        app.flash = Some(format!("deleted {}", e.name));
                                    }
                                    Err(err) => {
                                        app.flash = Some(format!("delete failed: {err}"));
                                    }
                                }
                            }
                            app.mode = Mode::Browse;
                            app.refresh();
                        } else {
                            app.flash = Some("delete cancelled (type exactly 'yes')".to_string());
                            app.mode = Mode::Message;
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::ConfirmYes(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::ConfirmYes(field);
                    }
                    _ => {
                        app.mode = Mode::ConfirmYes(field);
                    }
                },
                Mode::Help => {
                    app.mode = Mode::Browse;
                }
                Mode::Message => {
                    app.mode = Mode::Browse;
                }
            }
        }
    }
}
