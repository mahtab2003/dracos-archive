//! `dracmon-tui` — the dracOS system monitor (Phase 8 M4).
//!
//! `/proc`-only: overall CPU %, memory/swap, and a per-process
//! table (pid, user, %cpu, %mem, RSS, command), refreshed every
//! second. Sort with `c` (cpu), `m` (mem), `p` (pid) — pressing
//! the same key again reverses the order. `/` filters by command
//! substring. `k` kills the selected process: a signal menu
//! (1 = SIGTERM, 2 = SIGKILL) then a confirm dialog; the kill
//! itself goes through the `dracmon_tui` library, which refuses
//! PID 1 and the monitor's own pid. `r` refreshes now, `q` or
//! Ctrl+Q quits, `?` shows help.
//!
//! After quitting it prints `MON-QUIT-OK` so the pty driver can
//! verify the loop from the transcript alone.

use dracmon_tui::{kill_process, sort_processes, Process, Snapshot, SortKey, SIGKILL, SIGTERM};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    dialog, progress_bar, render_list, status_bar, ListItem, ListState, Rect, TextField,
};
use dractui::{KeyReader, Terminal};
use std::time::{Duration, Instant};

/// Refresh interval for the /proc snapshot.
const REFRESH: Duration = Duration::from_millis(1000);

enum Mode {
    List,
    Filter(TextField),
    KillMenu,
    KillConfirm { pid: u32, sig: i32, cmd: String },
    Help,
}

struct App {
    snap: Snapshot,
    prev: Option<Snapshot>,
    sort: SortKey,
    descending: bool,
    filter: String,
    state: ListState,
    mode: Mode,
    flash: Option<String>,
    last_refresh: Instant,
}

impl App {
    fn new(snap: Snapshot) -> App {
        let mut app = App {
            snap,
            prev: None,
            sort: SortKey::Cpu,
            descending: true,
            filter: String::new(),
            state: ListState::default(),
            mode: Mode::List,
            flash: None,
            last_refresh: Instant::now(),
        };
        app.apply_sort();
        app
    }

    /// Processes passing the command filter, in display order.
    fn visible(&self) -> Vec<&Process> {
        let needle = self.filter.to_lowercase();
        self.snap
            .procs
            .iter()
            .filter(|p| needle.is_empty() || p.cmd.to_lowercase().contains(&needle))
            .collect()
    }

    fn apply_sort(&mut self) {
        sort_processes(&mut self.snap.procs, self.sort, self.descending);
    }

    fn refresh(&mut self) {
        let selected_pid = self.visible().get(self.state.selected).map(|p| p.pid);
        match Snapshot::read_live() {
            Ok(mut snap) => {
                if let Some(prev) = self.prev.take() {
                    snap = snap.with_cpu_pct(&prev);
                }
                // The snapshot just replaced becomes the previous
                // one for the next delta.
                self.prev = Some(std::mem::replace(&mut self.snap, snap));
                self.apply_sort();
                if let Some(pid) = selected_pid {
                    if let Some(idx) = self.visible().iter().position(|p| p.pid == pid) {
                        self.state.selected = idx;
                    } else {
                        self.state.selected = self
                            .state
                            .selected
                            .min(self.visible().len().saturating_sub(1));
                    }
                }
            }
            Err(e) => {
                self.flash = Some(format!("refresh failed: {e}"));
            }
        }
        self.last_refresh = Instant::now();
    }

    fn set_sort(&mut self, key: SortKey) {
        if self.sort == key {
            self.descending = !self.descending;
        } else {
            self.sort = key;
            self.descending = key != SortKey::Pid;
        }
        self.apply_sort();
    }

    fn sort_label(&self) -> &'static str {
        match (self.sort, self.descending) {
            (SortKey::Cpu, true) => "cpu ↓",
            (SortKey::Cpu, false) => "cpu ↑",
            (SortKey::Mem, true) => "mem ↓",
            (SortKey::Mem, false) => "mem ↑",
            (SortKey::Pid, true) => "pid ↓",
            (SortKey::Pid, false) => "pid ↑",
        }
    }

    fn status_left(&self) -> String {
        // The flash (kill result) and the filter come first: the
        // draw step truncates the tail to keep the status bar
        // within the terminal width, and those must never be cut.
        let mut s = String::new();
        if let Some(f) = &self.flash {
            s.push_str(f);
            s.push_str(" · ");
        }
        if !self.filter.is_empty() {
            s.push_str(&format!("filt: {} · ", self.filter));
        }
        s.push_str(&format!(
            "CPU {:.0}% · Mem {:.0}% · Swap {:.0}% · {} procs",
            cpu_busy(&self.snap, self.prev.as_ref()),
            self.snap.mem.used_pct(),
            if self.snap.mem.swap_total_kb == 0 {
                0.0
            } else {
                self.snap.mem.swap_used_kb() as f32 / self.snap.mem.swap_total_kb as f32 * 100.0
            },
            self.snap.procs.len(),
        ));
        s
    }

    fn status_right(&self) -> String {
        format!("sort {} · k kill · q quit", self.sort_label())
    }
}

/// Overall busy % between the current snapshot and its
/// predecessor (0.0 on the first snapshot).
fn cpu_busy(snap: &Snapshot, prev: Option<&Snapshot>) -> f32 {
    match prev {
        Some(p) => dracmon_tui::CpuTotals::busy_pct(&p.cpu, &snap.cpu),
        None => 0.0,
    }
}

/// Truncate the status-bar left text so it can never run into
/// the right text: `status_bar` writes both sides blindly, and
/// at 80 columns a long left string overwrites the right hints
/// (and vice versa — the tail of the left string is where the
/// kill flash lives). One space separates the two sides.
fn truncate_left(left: &str, width: u16, right: &str) -> String {
    let max = (width as usize).saturating_sub(right.chars().count() + 3);
    left.chars().take(max).collect()
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    buf.write_str_trunc(
        1,
        0,
        "dracmon-tui — system monitor",
        w.saturating_sub(2),
        bar,
    );
    // CPU + memory bars.
    let cpu = cpu_busy(&app.snap, app.prev.as_ref()) / 100.0;
    let mem = app.snap.mem.used_pct() / 100.0;
    let label = Cell::new(' ', theme.fg, theme.bg);
    buf.write_str(1, 1, "CPU", label);
    progress_bar(buf, Rect::new(5, 1, w.saturating_sub(6), 1), cpu, theme);
    buf.write_str(1, 2, "MEM", label);
    progress_bar(buf, Rect::new(5, 2, w.saturating_sub(6), 1), mem, theme);
    // Table header.
    let head = Cell::new(' ', theme.dim, theme.bg);
    buf.write_str_trunc(0, 3, "   PID USER     %CPU  %MEM     RSS COMMAND", w, head);
    // Process rows.
    let visible = app.visible();
    let items: Vec<ListItem> = visible.iter().map(|p| ListItem::new(&p.row())).collect();
    let list_h = h.saturating_sub(5);
    render_list(
        buf,
        Rect::new(0, 4, w, list_h),
        &items,
        &mut app.state,
        theme,
    );
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &truncate_left(&app.status_left(), w, &app.status_right()),
        &app.status_right(),
        theme,
    );
    // Overlays. The kill-menu description is computed (owned)
    // before matching on app.mode: visible() borrows the whole
    // app, which would conflict with the &mut mode borrow.
    let sel_desc: Option<(u32, String)> = app
        .visible()
        .get(app.state.selected)
        .map(|p| (p.pid, p.cmd.clone()));
    match &mut app.mode {
        Mode::Filter(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Filter",
                &["Command contains:"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::KillMenu => {
            let desc = match &sel_desc {
                Some((pid, cmd)) => format!("Kill PID {pid} ({cmd})?"),
                None => "No process selected.".to_string(),
            };
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Kill process",
                &[
                    &desc,
                    "1 ... SIGTERM (polite)",
                    "2 ... SIGKILL (force)",
                    "Esc ... cancel",
                ],
                theme,
            );
        }
        Mode::KillConfirm { pid, sig, cmd } => {
            let signame = if *sig == SIGTERM {
                "SIGTERM"
            } else {
                "SIGKILL"
            };
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Confirm kill",
                &[
                    &format!("Kill PID {pid} ({cmd}) with {signame}?"),
                    "Press y to kill, any other key cancels.",
                ],
                theme,
            );
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracmon-tui",
                &[
                    "Up/Down, PgUp/PgDn, Home/End . select process",
                    "c / m / p ................... sort cpu/mem/pid",
                    "/ ........................... filter by command",
                    "k ........................... kill selected process",
                    "r ........................... refresh now",
                    "q, Ctrl+Q ................... quit",
                    "? ........................... this help",
                ],
                theme,
            );
        }
        Mode::List => {}
    }
}

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracmon-tui 0.1.0 — dracOS system monitor");
        println!("usage: dracmon-tui");
        println!("  CPU/mem/process table from /proc. c/m/p sorts, / filters, k kills, q quits.");
        return 0;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracmon-tui 0.1.0");
        return 0;
    }
    if args.len() > 1 {
        eprintln!("dracmon-tui: usage: dracmon-tui");
        return 1;
    }
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever else follows (the dracedit order).
    // `Terminal` restores termios on drop, so a load failure after
    // a successful enter still leaves the terminal clean.
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracmon-tui: {e}");
            return 1;
        }
    };
    let snap = match Snapshot::read_live() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracmon-tui: cannot read /proc: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(snap);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracmon-tui: {e}");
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
            eprintln!("dracmon-tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracmon-tui: write failed: {e}");
            return 1;
        }
        prev = next;
        if app.last_refresh.elapsed() >= REFRESH {
            app.refresh();
        }
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracmon-tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            let mode = std::mem::replace(&mut app.mode, Mode::List);
            match mode {
                Mode::List => match key {
                    Key::Ctrl('q') | Key::Char('q') => {
                        term.leave();
                        println!("MON-QUIT-OK");
                        return 0;
                    }
                    Key::Ctrl('h') | Key::Char('?') => app.mode = Mode::Help,
                    Key::Char('c') => app.set_sort(SortKey::Cpu),
                    Key::Char('m') => app.set_sort(SortKey::Mem),
                    Key::Char('p') => app.set_sort(SortKey::Pid),
                    Key::Char('r') => app.refresh(),
                    Key::Char('/') => {
                        app.mode = Mode::Filter(TextField::new(&app.filter));
                    }
                    Key::Char('k') => {
                        app.mode = Mode::KillMenu;
                    }
                    Key::Up => app.state.up(),
                    Key::Down => app.state.down(app.visible().len()),
                    Key::Home => app.state.home(),
                    Key::End => app.state.end(app.visible().len()),
                    Key::PageUp => app.state.page_up(10),
                    Key::PageDown => app.state.page_down(app.visible().len(), 10),
                    _ => {}
                },
                Mode::Filter(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        app.filter = field.text.trim().to_string();
                        app.state.selected = 0;
                        app.state.offset = 0;
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::Filter(field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::Filter(field);
                    }
                    _ => {
                        app.mode = Mode::Filter(field);
                    }
                },
                Mode::KillMenu => match key {
                    Key::Escape => {}
                    Key::Char('1') | Key::Char('2') => {
                        let sig = if key == Key::Char('1') {
                            SIGTERM
                        } else {
                            SIGKILL
                        };
                        if let Some(p) = app.visible().get(app.state.selected) {
                            let pid = p.pid;
                            let cmd = p.cmd.clone();
                            app.mode = Mode::KillConfirm { pid, sig, cmd };
                        }
                    }
                    _ => app.mode = Mode::KillMenu,
                },
                Mode::KillConfirm { pid, sig, cmd: _ } => match key {
                    Key::Char('y') | Key::Char('Y') => match kill_process(pid, sig) {
                        Ok(()) => {
                            app.flash = Some(format!("killed {pid}"));
                            app.refresh();
                        }
                        Err(e) => {
                            app.flash = Some(format!("kill {pid} failed: {e}"));
                        }
                    },
                    _ => {}
                },
                Mode::Help => {
                    app.mode = Mode::List;
                }
            }
        }
    }
}
