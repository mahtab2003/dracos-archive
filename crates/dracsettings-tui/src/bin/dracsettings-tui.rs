//! `dracsettings-tui` — the dracOS settings front-end (Phase 8 M7).
//!
//! Four views (Tab / 1–4): System (hostname, timezone), Users
//! (+ Groups with `G`), Services (dracinit units), Keychain
//! (vault status, report-only). Every change writes through the
//! owning library (`dracsettings_tui`) and is audited; password
//! changes go through the dracpam `passwd` service, never by
//! writing shadow directly.
//!
//! Root: `DRACSETTINGS_ROOT` (default "/"). With a fixture root
//! the hostname is written to the file only — `sethostname` is
//! applied live only when the root is the real "/" (a test must
//! never rename the host it runs on). Mutations need root
//! (decision 4): a non-root caller gets a flash naming the CLI
//! alternative instead of a silent refusal.
//!
//! Start / stop (Phase 8 M7 control channel): `s` / `x` on the
//! Services view send START / STOP to dracinit (PID 1) over
//! `/run/dracinit.sock` and flash PID 1's reply; the view is
//! refreshed afterwards so the running column follows the real
//! state. With no dracinit listening the flash says so.
//!
//! After quitting it prints `SET-QUIT-OK` so the pty driver can verify the loop from the transcript alone.

use dracsettings_tui::{
    add_group, add_user, change_password, hostname, is_root, keychain_status, list_groups,
    list_timezones, list_units, list_users, remove_group, remove_user, service_start, service_stop,
    set_hostname, set_timezone, set_unit_enabled, timezone, GroupRow, KeyRow, UnitRow, UserRow,
};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    dialog, render_list, status_bar, text_view, ListItem, ListState, Rect, TextField,
};
use dractui::{KeyReader, Terminal};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    System,
    Users,
    Services,
    Keychain,
}

impl View {
    fn label(self) -> &'static str {
        match self {
            View::System => "System",
            View::Users => "Users",
            View::Services => "Services",
            View::Keychain => "Keychain",
        }
    }
    fn next(self) -> View {
        match self {
            View::System => View::Users,
            View::Users => View::Services,
            View::Services => View::Keychain,
            View::Keychain => View::System,
        }
    }
}

enum ConfirmAction {
    RemoveUser(String),
    RemoveGroup(String),
    DisableUnit(String),
}

enum Mode {
    View,
    EditHostname(TextField),
    EditTimezone(TextField),
    AddUser(TextField),
    AddGroup(TextField),
    ChangePassword {
        user: String,
        new: TextField,
        confirm: TextField,
        confirming: bool,
    },
    Confirm {
        message: String,
        action: ConfirmAction,
    },
    Help,
}

struct App {
    root: PathBuf,
    view: View,
    show_groups: bool,
    hostname: String,
    timezone: String,
    zones: Vec<String>,
    users: Vec<UserRow>,
    groups: Vec<GroupRow>,
    units: Vec<UnitRow>,
    keys: Vec<KeyRow>,
    load_error: Option<String>,
    state: ListState,
    mode: Mode,
    flash: Option<String>,
}

impl App {
    fn new(root: PathBuf) -> App {
        let mut app = App {
            root,
            view: View::System,
            show_groups: false,
            hostname: String::new(),
            timezone: String::new(),
            zones: Vec::new(),
            users: Vec::new(),
            groups: Vec::new(),
            units: Vec::new(),
            keys: Vec::new(),
            load_error: None,
            state: ListState::default(),
            mode: Mode::View,
            flash: None,
        };
        app.refresh();
        app
    }

    /// Reload every view's data from the owning libraries. A load
    /// failure leaves the previous rows in place and is shown as
    /// the load error — the TUI never blanks the screen on a
    /// transient read failure.
    fn refresh(&mut self) {
        self.load_error = None;
        match hostname(&self.root) {
            Ok(h) => self.hostname = h,
            Err(e) => self.load_error = Some(e),
        }
        match timezone(&self.root) {
            Ok(t) => self.timezone = t,
            Err(e) => self.load_error = Some(e),
        }
        self.zones = list_timezones(&self.root);
        match list_users(&self.root) {
            Ok(u) => self.users = u,
            Err(e) => self.load_error = Some(e),
        }
        match list_groups(&self.root) {
            Ok(g) => self.groups = g,
            Err(e) => self.load_error = Some(e),
        }
        match list_units(&self.root) {
            Ok(u) => self.units = u,
            Err(e) => self.load_error = Some(e),
        }
        match keychain_status(&self.root) {
            Ok(k) => self.keys = k,
            Err(e) => self.load_error = Some(e),
        }
        let len = self.visible_len();
        if self.state.selected >= len && len > 0 {
            self.state.selected = len - 1;
        }
    }

    fn visible_len(&self) -> usize {
        match self.view {
            View::System => 0,
            View::Users => {
                if self.show_groups {
                    self.groups.len()
                } else {
                    self.users.len()
                }
            }
            View::Services => self.units.len(),
            View::Keychain => self.keys.len(),
        }
    }

    fn selected_user(&self) -> Option<&UserRow> {
        if self.view != View::Users || self.show_groups {
            return None;
        }
        self.users.get(self.state.selected)
    }

    fn selected_group(&self) -> Option<&GroupRow> {
        if self.view != View::Users || !self.show_groups {
            return None;
        }
        self.groups.get(self.state.selected)
    }

    fn selected_unit(&self) -> Option<&UnitRow> {
        if self.view != View::Services {
            return None;
        }
        self.units.get(self.state.selected)
    }

    /// Mutations need root (decision 4). Returns true when the
    /// caller must stop: the flash names what to run instead.
    fn need_root(&mut self) -> bool {
        if is_root() {
            return false;
        }
        // Short on purpose: the status bar left-truncates anything
        // over ~46 chars at 80 columns, and the head is what the
        // e2e driver waits on — a longer text here lost "needs
        // root" entirely (M7 verify run 1, §B).
        self.flash = Some("needs root: run as root (or via dracdo)".to_string());
        true
    }

    fn set_view(&mut self, view: View) {
        self.view = view;
        self.state.selected = 0;
        self.state.offset = 0;
        self.refresh();
    }

    fn status_left(&self) -> String {
        if let Some(f) = &self.flash {
            return f.clone();
        }
        if let Some(e) = &self.load_error {
            return format!("load error: {e}");
        }
        match self.view {
            View::System => "h hostname · t timezone · r refresh".to_string(),
            View::Users => {
                if self.show_groups {
                    "a add group · d remove group · G users · r refresh".to_string()
                } else {
                    "a add user · d remove · p password · G groups · r refresh".to_string()
                }
            }
            View::Services => "s start · x stop · e enable · r refresh".to_string(),
            View::Keychain => "report-only: unlock is drackey's job · r refresh".to_string(),
        }
    }

    fn status_right(&self) -> String {
        let who = if is_root() { "root" } else { "user" };
        format!("{} · {} · q quit · ? help", self.view.label(), who)
    }
}

fn truncate_left(s: &str, width: usize, right: &str) -> String {
    let max = width.saturating_sub(right.chars().count() + 3);
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().skip(s.chars().count() - max).collect();
    out.insert(0, '…');
    out
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    let title = format!(
        "dracsettings-tui — {} settings",
        app.view.label().to_lowercase()
    );
    buf.write_str_trunc(1, 0, &title, w.saturating_sub(2), bar);
    let body = Rect::new(0, 1, w, h.saturating_sub(2));
    match app.view {
        View::System => {
            let zoneinfo = if app.zones.is_empty() {
                "zone list unavailable"
            } else {
                "zone list loaded"
            };
            let root_line = if app.root.as_os_str() != "/" {
                format!("Root: {}", app.root.display())
            } else {
                String::new()
            };
            let lines: Vec<String> = vec![
                format!(
                    "Hostname: {}",
                    if app.hostname.is_empty() {
                        "(unset)"
                    } else {
                        &app.hostname
                    }
                ),
                format!(
                    "Timezone: {}",
                    if app.timezone.is_empty() {
                        "(unset)"
                    } else {
                        &app.timezone
                    }
                ),
                format!("Zones: {} known ({zoneinfo})", app.zones.len()),
                root_line,
                String::new(),
                "h ... change hostname".to_string(),
                "t ... change timezone (type a zone name)".to_string(),
            ];
            text_view(buf, body, &lines, 0, theme);
        }
        View::Users => {
            if app.show_groups {
                let items: Vec<ListItem> = app
                    .groups
                    .iter()
                    .map(|g| {
                        ListItem::with_hint(
                            &format!("{:<16} gid {:<6}", g.name, g.gid),
                            &g.members.join(", "),
                        )
                    })
                    .collect();
                render_list(buf, body, &items, &mut app.state, theme);
            } else {
                let items: Vec<ListItem> = app
                    .users
                    .iter()
                    .map(|u| {
                        ListItem::with_hint(
                            &format!("{:<16} {:<6} {}", u.name, u.uid, u.shell),
                            &format!("{} · {} · {}", u.home, u.gecos, u.password_state.label()),
                        )
                    })
                    .collect();
                render_list(buf, body, &items, &mut app.state, theme);
            }
        }
        View::Services => {
            let items: Vec<ListItem> = app
                .units
                .iter()
                .map(|u| {
                    ListItem::with_hint(
                        &format!(
                            "{:<24} {:<9} {:<8}",
                            u.name,
                            if u.enabled { "enabled" } else { "disabled" },
                            if u.running { "running" } else { "stopped" },
                        ),
                        &format!("restart={} · {}", u.restart, u.description),
                    )
                })
                .collect();
            render_list(buf, body, &items, &mut app.state, theme);
        }
        View::Keychain => {
            let items: Vec<ListItem> = app
                .keys
                .iter()
                .map(|k| {
                    ListItem::with_hint(
                        &format!("{:<16} uid {:<6}", k.name, k.uid),
                        &format!("vault: {}", k.vault.label()),
                    )
                })
                .collect();
            render_list(buf, body, &items, &mut app.state, theme);
        }
    }
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &truncate_left(&app.status_left(), w as usize, &app.status_right()),
        &app.status_right(),
        theme,
    );
    match &mut app.mode {
        Mode::EditHostname(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Hostname",
                &["New hostname (letters, digits, '-'):"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::EditTimezone(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Timezone",
                &["Zone name (e.g. Asia/Karachi, Europe/London, UTC):"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::AddUser(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Add user",
                &["Username (new account is locked; set a password with p):"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::AddGroup(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Add group",
                &["Group name:"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::ChangePassword {
            user,
            new,
            confirm,
            confirming,
        } => {
            let title = format!("Change password — {user}");
            let (label, field) = if *confirming {
                ("Repeat the new password:", confirm)
            } else {
                ("New password (min 8 characters):", new)
            };
            let inner = dialog(buf, Rect::new(0, 0, w, h), &title, &[label], theme);
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::Confirm { message, .. } => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Confirm",
                &[message, "Press y to confirm, any other key cancels."],
                theme,
            );
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracsettings-tui",
                &[
                    "Tab, 1–4 .................... switch view",
                    "Up/Down, PgUp/PgDn, Home/End  select row",
                    "System: h hostname · t timezone",
                    "Users: a add · d remove · p password · G groups",
                    "Services: s start · x stop · e enable/disable",
                    "Keychain: report-only",
                    "r ........................... refresh",
                    "q, Ctrl+Q ................... quit",
                    "? ........................... this help",
                ],
                theme,
            );
        }
        Mode::View => {}
    }
}

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracsettings-tui 0.1.0 — dracOS settings front-end");
        println!("usage: dracsettings-tui");
        println!("  System, Users, Services and Keychain views. Tab switches view, q quits.");
        println!("  Root: DRACSETTINGS_ROOT (default /). Mutations need root.");
        return 0;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracsettings-tui 0.1.0");
        return 0;
    }
    if args.len() > 1 {
        eprintln!("dracsettings-tui: usage: dracsettings-tui");
        return 1;
    }
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever else follows (the dracedit order).
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracsettings-tui: {e}");
            return 1;
        }
    };
    let root = std::env::var("DRACSETTINGS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"));
    let theme = term.theme;
    let mut app = App::new(root);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracsettings-tui: {e}");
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
            eprintln!("dracsettings-tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracsettings-tui: write failed: {e}");
            return 1;
        }
        prev = next;
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracsettings-tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            let mode = std::mem::replace(&mut app.mode, Mode::View);
            match mode {
                Mode::View => match key {
                    Key::Ctrl('q') | Key::Char('q') => {
                        term.leave();
                        println!("SET-QUIT-OK");
                        return 0;
                    }
                    Key::Ctrl('h') | Key::Char('?') => app.mode = Mode::Help,
                    Key::Tab => app.set_view(app.view.next()),
                    Key::Char('1') => app.set_view(View::System),
                    Key::Char('2') => app.set_view(View::Users),
                    Key::Char('3') => app.set_view(View::Services),
                    Key::Char('4') => app.set_view(View::Keychain),
                    Key::Char('r') => app.refresh(),
                    Key::Up => app.state.up(),
                    Key::Down => app.state.down(app.visible_len()),
                    Key::Home => app.state.home(),
                    Key::End => app.state.end(app.visible_len()),
                    Key::PageUp => app.state.page_up(10),
                    Key::PageDown => app.state.page_down(app.visible_len(), 10),
                    Key::Char('h') if app.view == View::System => {
                        if !app.need_root() {
                            app.mode = Mode::EditHostname(TextField::new(&app.hostname));
                        }
                    }
                    Key::Char('t') if app.view == View::System => {
                        if !app.need_root() {
                            app.mode = Mode::EditTimezone(TextField::new(&app.timezone));
                        }
                    }
                    Key::Char('G') if app.view == View::Users => {
                        app.show_groups = !app.show_groups;
                        app.state.selected = 0;
                        app.state.offset = 0;
                    }
                    Key::Char('a') if app.view == View::Users => {
                        if !app.need_root() {
                            if app.show_groups {
                                app.mode = Mode::AddGroup(TextField::new(""));
                            } else {
                                app.mode = Mode::AddUser(TextField::new(""));
                            }
                        }
                    }
                    Key::Char('d') if app.view == View::Users => {
                        if !app.need_root() {
                            if app.show_groups {
                                if let Some(g) = app.selected_group() {
                                    let name = g.name.clone();
                                    app.mode = Mode::Confirm {
                                        message: format!("Remove group '{name}'?"),
                                        action: ConfirmAction::RemoveGroup(name),
                                    };
                                }
                            } else if let Some(u) = app.selected_user() {
                                let name = u.name.clone();
                                app.mode = Mode::Confirm {
                                    message: format!(
                                        "Remove user '{name}'? (home {} stays on disk)",
                                        u.home
                                    ),
                                    action: ConfirmAction::RemoveUser(name),
                                };
                            }
                        }
                    }
                    Key::Char('p') if app.view == View::Users && !app.show_groups => {
                        if !app.need_root() {
                            if let Some(u) = app.selected_user() {
                                let mut new = TextField::new("");
                                new.set_masked(true);
                                let mut confirm = TextField::new("");
                                confirm.set_masked(true);
                                app.mode = Mode::ChangePassword {
                                    user: u.name.clone(),
                                    new,
                                    confirm,
                                    confirming: false,
                                };
                            }
                        }
                    }
                    Key::Char('e') if app.view == View::Services => {
                        if !app.need_root() {
                            if let Some(u) = app.selected_unit() {
                                let name = u.name.clone();
                                if u.enabled {
                                    app.mode = Mode::Confirm {
                                        message: format!(
                                            "Disable '{name}'? It will not start at the next boot."
                                        ),
                                        action: ConfirmAction::DisableUnit(name),
                                    };
                                } else {
                                    match set_unit_enabled(&app.root, &name, true) {
                                        Ok(_) => {
                                            app.flash = Some(format!("Service '{name}' enabled"));
                                            app.refresh();
                                        }
                                        Err(e) => app.flash = Some(e),
                                    }
                                }
                            }
                        }
                    }
                    Key::Char('s') if app.view == View::Services => {
                        if !app.need_root() {
                            if let Some(u) = app.selected_unit() {
                                let name = u.name.clone();
                                match service_start(&name) {
                                    Ok(detail) => {
                                        app.flash = Some(format!("{name}: {detail}"));
                                        app.refresh();
                                    }
                                    Err(e) => app.flash = Some(e),
                                }
                            }
                        }
                    }
                    Key::Char('x') if app.view == View::Services => {
                        if !app.need_root() {
                            if let Some(u) = app.selected_unit() {
                                let name = u.name.clone();
                                match service_stop(&name) {
                                    Ok(detail) => {
                                        app.flash = Some(format!("{name}: {detail}"));
                                        app.refresh();
                                    }
                                    Err(e) => app.flash = Some(e),
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Mode::EditHostname(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let name = field.text.trim().to_string();
                        // Live apply only on the real root — a
                        // fixture root must never rename the host.
                        let live = app.root.as_os_str() == "/";
                        match set_hostname(&app.root, &name, live) {
                            Ok(()) => {
                                app.flash = Some(if live {
                                    format!("Hostname set to {name}")
                                } else {
                                    format!("Hostname set to {name} (file only)")
                                });
                                app.refresh();
                            }
                            Err(e) => app.flash = Some(e),
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::EditHostname(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::EditHostname(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::EditHostname(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::EditHostname(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::EditHostname(field);
                    }
                    _ => app.mode = Mode::EditHostname(field),
                },
                Mode::EditTimezone(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let zone = field.text.trim().to_string();
                        match set_timezone(&app.root, &zone) {
                            Ok(out) => {
                                app.flash = Some(if out.zoneinfo_present {
                                    format!("Timezone set to {zone}")
                                } else {
                                    format!("Timezone set to {zone} (no zoneinfo data installed — times use UTC until tzdata is installed)")
                                });
                                app.refresh();
                            }
                            Err(e) => app.flash = Some(e),
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::EditTimezone(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::EditTimezone(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::EditTimezone(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::EditTimezone(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::EditTimezone(field);
                    }
                    _ => app.mode = Mode::EditTimezone(field),
                },
                Mode::AddUser(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let name = field.text.trim().to_string();
                        match add_user(&app.root, &name) {
                            Ok(()) => {
                                app.flash = Some(format!("User {name} added (locked, no home)"));
                                app.refresh();
                            }
                            Err(e) => app.flash = Some(e),
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::AddUser(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::AddUser(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::AddUser(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::AddUser(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::AddUser(field);
                    }
                    _ => app.mode = Mode::AddUser(field),
                },
                Mode::AddGroup(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        let name = field.text.trim().to_string();
                        match add_group(&app.root, &name) {
                            Ok(()) => {
                                app.flash = Some(format!("Group {name} added"));
                                app.refresh();
                            }
                            Err(e) => app.flash = Some(e),
                        }
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::AddGroup(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::AddGroup(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::AddGroup(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::AddGroup(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::AddGroup(field);
                    }
                    _ => app.mode = Mode::AddGroup(field),
                },
                Mode::ChangePassword {
                    user,
                    mut new,
                    mut confirm,
                    confirming,
                } => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        if !confirming {
                            app.mode = Mode::ChangePassword {
                                user,
                                new,
                                confirm,
                                confirming: true,
                            };
                        } else if new.text != confirm.text {
                            app.flash = Some("Passwords do not match — try again".to_string());
                        } else {
                            match change_password(&app.root, &user, None, &new.text) {
                                Ok(()) => {
                                    app.flash = Some(format!("Password for {user} changed"));
                                    app.refresh();
                                }
                                Err(e) => app.flash = Some(e),
                            }
                        }
                    }
                    Key::Backspace => {
                        if confirming {
                            confirm.backspace();
                        } else {
                            new.backspace();
                        }
                        app.mode = Mode::ChangePassword {
                            user,
                            new,
                            confirm,
                            confirming,
                        };
                    }
                    Key::Delete => {
                        if confirming {
                            confirm.delete();
                        } else {
                            new.delete();
                        }
                        app.mode = Mode::ChangePassword {
                            user,
                            new,
                            confirm,
                            confirming,
                        };
                    }
                    Key::Char(c) => {
                        if confirming {
                            confirm.insert(c);
                        } else {
                            new.insert(c);
                        }
                        app.mode = Mode::ChangePassword {
                            user,
                            new,
                            confirm,
                            confirming,
                        };
                    }
                    _ => {
                        app.mode = Mode::ChangePassword {
                            user,
                            new,
                            confirm,
                            confirming,
                        };
                    }
                },
                Mode::Confirm { message, action } => match key {
                    Key::Char('y') | Key::Char('Y') => {
                        let _ = message;
                        match action {
                            ConfirmAction::RemoveUser(name) => {
                                match remove_user(&app.root, &name) {
                                    Ok(_home) => {
                                        // The home path stays on disk;
                                        // the confirm dialog already
                                        // said so — the flash stays
                                        // short enough to survive the
                                        // 80-column status bar.
                                        app.flash = Some(format!("User {name} removed"));
                                        app.refresh();
                                    }
                                    Err(e) => app.flash = Some(e),
                                }
                            }
                            ConfirmAction::RemoveGroup(name) => {
                                match remove_group(&app.root, &name) {
                                    Ok(()) => {
                                        app.flash = Some(format!("Group {name} removed"));
                                        app.refresh();
                                    }
                                    Err(e) => app.flash = Some(e),
                                }
                            }
                            ConfirmAction::DisableUnit(name) => {
                                match set_unit_enabled(&app.root, &name, false) {
                                    Ok(_) => {
                                        app.flash = Some(format!("Service '{name}' disabled"));
                                        app.refresh();
                                    }
                                    Err(e) => app.flash = Some(e),
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Mode::Help => {}
            }
        }
    }
}
