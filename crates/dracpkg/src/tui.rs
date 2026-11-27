//! `dracpkg tui` — the package manager front-end (Phase 8 M5).
//!
//! Wraps the `dracpkg` library (never re-implements solving):
//! installed list, repo search, install/remove with a progress
//! bar, group list + install/remove. Every result shown is the
//! library's real result; a failed install shows the library's
//! error verbatim. Long operations run in a worker thread so the
//! UI keeps animating its progress bar while the solver, the
//! network fetch or the file placement runs.
//!
//! Privilege model (design decision 4): privileged operations
//! refuse cleanly as non-root. Before starting an install /
//! remove / group operation the TUI probes whether the install
//! root and the state dir accept a new file; a failed probe
//! shows a dialog naming the CLI command to run instead
//! (`dracpkg install …` as root, or via `dracdo`). The TUI never
//! embeds a password prompt of its own.
//!
//! After quitting it prints `PKG-QUIT-OK` so the pty driver can
//! verify the loop from the transcript alone.

use crate::client::{ClientConfig, RepoClient};
use crate::groups::Group;
use crate::install::{
    self, InstallReport, InstallRoot, InstalledPackage, PackageSource, RepoSource,
};
use crate::repo::IndexPackage;
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    dialog, progress_bar, render_list, status_bar, text_view, ListItem, ListState, Rect, TextField,
};
use dractui::{KeyReader, Terminal};
use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};

/// Arguments for the TUI: the install root and the resolved repo
/// client configuration (repo, channel, arch, pubkey, state dir).
pub struct TuiArgs {
    pub root: InstallRoot,
    pub config: ClientConfig,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Installed,
    Available,
    Groups,
}

impl View {
    fn title(self) -> &'static str {
        match self {
            View::Installed => "Installed",
            View::Available => "Available",
            View::Groups => "Groups",
        }
    }
}

enum Job {
    Update,
    Install(String),
    Remove(String),
    GroupInstall(String),
    GroupRemove(String),
}

enum JobOutcome {
    Ok(Vec<String>),
    Err(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmKind {
    RemovePackage,
    RemoveGroup,
}

enum Mode {
    List,
    Search(TextField),
    Confirm {
        kind: ConfirmKind,
        name: String,
    },
    Result {
        title: String,
        lines: Vec<String>,
        scroll: usize,
    },
    Help,
    Working {
        label: String,
    },
}

struct App {
    root: InstallRoot,
    config: ClientConfig,
    view: View,
    installed: Vec<InstalledPackage>,
    available: Vec<IndexPackage>,
    index_note: Option<String>,
    groups: Vec<Group>,
    groups_note: Option<String>,
    filter: String,
    list: ListState,
    mode: Mode,
    flash: Option<String>,
    spinner: usize,
    job_rx: Option<Receiver<JobOutcome>>,
}

impl App {
    fn new(root: InstallRoot, config: ClientConfig) -> App {
        let mut app = App {
            root,
            config,
            view: View::Available,
            installed: Vec::new(),
            available: Vec::new(),
            index_note: None,
            groups: Vec::new(),
            groups_note: None,
            filter: String::new(),
            list: ListState::default(),
            mode: Mode::List,
            flash: None,
            spinner: 0,
            job_rx: None,
        };
        app.reload();
        app
    }

    /// Re-read the installed list, the cached index and the cached
    /// groups. Load failures become notes, never a fatal error:
    /// a TUI with no cached index is still useful for browsing
    /// what is installed, and `u` can fetch the index.
    fn reload(&mut self) {
        let client = RepoClient::new(self.config.clone());
        match install::list_installed(&self.root) {
            Ok(list) => self.installed = list,
            Err(e) => self.flash = Some(format!("installed list failed: {e}")),
        }
        match client.load_cached() {
            Ok(index) => {
                self.available = index.packages;
                self.index_note = None;
            }
            Err(e) => {
                self.available.clear();
                self.index_note = Some(format!("{e} — press u to update"));
            }
        }
        match client.load_cached_groups() {
            Ok(Some(groups)) => {
                self.groups = groups;
                self.groups_note = None;
            }
            Ok(None) => {
                self.groups.clear();
                self.groups_note =
                    Some("this repo publishes no groups — press u to update".to_string());
            }
            Err(e) => {
                self.groups.clear();
                self.groups_note = Some(e);
            }
        }
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        let len = self.row_count();
        if self.list.selected >= len {
            self.list.selected = len.saturating_sub(1);
        }
    }

    fn row_count(&self) -> usize {
        match self.view {
            View::Installed => self.installed.len(),
            View::Available => filter_available(&self.available, &self.filter).len(),
            View::Groups => self.groups.len(),
        }
    }

    /// Rows for the current view, in display order.
    fn rows(&self) -> Vec<ListItem> {
        match self.view {
            View::Installed => self
                .installed
                .iter()
                .map(|p| ListItem::new(&format!("{} {} {}", p.name, p.version, p.arch.as_str())))
                .collect(),
            View::Available => filter_available(&self.available, &self.filter)
                .iter()
                .map(|p| {
                    let mark = if self.installed.iter().any(|i| i.name == p.name) {
                        " [installed]"
                    } else {
                        ""
                    };
                    ListItem::new(&format!("{} {}{}", p.name, p.version, mark))
                })
                .collect(),
            View::Groups => self
                .groups
                .iter()
                .map(|g| {
                    let n = g
                        .packages
                        .iter()
                        .filter(|m| self.installed.iter().any(|i| &i.name == *m))
                        .count();
                    ListItem::new(&format!(
                        "{}: {} ({} installed)",
                        g.name,
                        g.packages.join(", "),
                        n
                    ))
                })
                .collect(),
        }
    }

    /// Empty-view note, if the current view has no rows.
    fn empty_note(&self) -> Option<String> {
        match self.view {
            View::Installed => {
                if self.installed.is_empty() {
                    Some("nothing installed yet".to_string())
                } else {
                    None
                }
            }
            View::Available => {
                if self.available.is_empty() {
                    self.index_note.clone()
                } else if filter_available(&self.available, &self.filter).is_empty() {
                    Some(format!("no packages match {:?}", self.filter))
                } else {
                    None
                }
            }
            View::Groups => {
                if self.groups.is_empty() {
                    self.groups_note.clone()
                } else {
                    None
                }
            }
        }
    }

    fn selected_available(&self) -> Option<IndexPackage> {
        filter_available(&self.available, &self.filter)
            .get(self.list.selected)
            .map(|p| (*p).clone())
    }

    fn selected_installed(&self) -> Option<InstalledPackage> {
        self.installed.get(self.list.selected).cloned()
    }

    fn selected_group(&self) -> Option<Group> {
        self.groups.get(self.list.selected).cloned()
    }

    fn set_view(&mut self, view: View) {
        self.view = view;
        self.list.selected = 0;
        self.list.offset = 0;
    }

    fn start_job(&mut self, job: Job, label: String) {
        let (tx, rx) = mpsc::channel();
        let root = InstallRoot {
            root: self.root.root.clone(),
            state_dir: self.root.state_dir.clone(),
        };
        let config = self.config.clone();
        std::thread::spawn(move || {
            let outcome = run_job(&root, &config, job);
            let _ = tx.send(outcome);
        });
        self.job_rx = Some(rx);
        self.mode = Mode::Working { label };
        self.spinner = 0;
    }

    fn finish_job(&mut self, outcome: JobOutcome) {
        self.reload();
        let (title, lines) = match outcome {
            JobOutcome::Ok(lines) => ("done".to_string(), lines),
            JobOutcome::Err(e) => ("failed".to_string(), vec![e]),
        };
        self.mode = Mode::Result {
            title,
            lines,
            scroll: 0,
        };
    }

    /// Start a privileged job, or show the non-root refusal
    /// naming the CLI command to run instead.
    fn start_privileged(&mut self, job: Job, label: String, what: &str, cli: &str) {
        match privilege_refusal(&self.root, what, cli) {
            Some(msg) => {
                self.mode = Mode::Result {
                    title: "needs root".to_string(),
                    lines: vec![msg],
                    scroll: 0,
                };
            }
            None => self.start_job(job, label),
        }
    }

    fn status_left(&self) -> String {
        let mut s = String::new();
        if let Some(f) = &self.flash {
            s.push_str(f);
            s.push_str(" · ");
        }
        if self.view == View::Available && !self.filter.is_empty() {
            s.push_str(&format!("filter {:?} · ", self.filter));
        }
        s.push_str(&format!(
            "{} installed · {} available · {} groups",
            self.installed.len(),
            self.available.len(),
            self.groups.len()
        ));
        s
    }

    fn status_right(&self) -> String {
        match self.view {
            View::Installed => "r remove · u update · ? help · q quit".to_string(),
            View::Available => "i install · / search · u update · ? help · q quit".to_string(),
            View::Groups => "i install group · r remove group · u update · q quit".to_string(),
        }
    }
}

/// Packages whose name contains `needle` (case-insensitive
/// substring — the same match as the CLI `search`), in index
/// order. An empty needle matches everything.
pub fn filter_available<'a>(pkgs: &'a [IndexPackage], needle: &str) -> Vec<&'a IndexPackage> {
    let needle = needle.to_lowercase();
    pkgs.iter()
        .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .collect()
}

/// Render an install report as display lines: one line per
/// installed/upgraded package, the file count, hook failures.
/// An empty report means the subject was already installed.
pub fn render_install_report(rep: &InstallReport, subject: &str) -> Vec<String> {
    if rep.installed.is_empty() && rep.upgraded.is_empty() {
        return vec![format!("{subject} is already installed")];
    }
    let mut lines = Vec::new();
    for (name, version) in &rep.installed {
        lines.push(format!("installed {name} {version}"));
    }
    for (name, from, to) in &rep.upgraded {
        lines.push(format!("upgraded {name} {from} -> {to}"));
    }
    lines.push(format!("{} file(s) placed", rep.files_placed));
    for f in &rep.hook_failures {
        lines.push(format!("hook FAILED: {f}"));
    }
    lines
}

/// Word-wrap one line to `width` columns (long words are split).
/// Lines already within the width come back unchanged.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 || line.chars().count() <= width {
        return vec![line.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in line.split(' ') {
        if word.chars().count() > width {
            // A single over-long word: flush the current line,
            // then split the word itself.
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let mut rest: Vec<char> = word.chars().collect();
            while rest.len() > width {
                out.push(rest.drain(..width).collect());
            }
            cur = rest.into_iter().collect();
            continue;
        }
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push_str(word);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Probe whether `dir` (or its nearest existing ancestor)
/// accepts a new file. Returns false when creation fails for any
/// reason; the probe file is removed again either way.
fn dir_writable(dir: &Path) -> bool {
    let mut target = dir.to_path_buf();
    loop {
        if target.exists() {
            break;
        }
        match target.parent() {
            Some(p) if !p.as_os_str().is_empty() => target = p.to_path_buf(),
            _ => return false,
        }
    }
    let probe = target.join(format!(".dracpkg-tui-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Refusal message for a privileged operation, naming the CLI
/// command to run instead — or None when the install root and
/// the state dir are both writable.
fn privilege_refusal(root: &InstallRoot, what: &str, cli: &str) -> Option<String> {
    if dir_writable(&root.root) && dir_writable(&root.state_dir) {
        None
    } else {
        Some(format!(
            "{what} needs root: run `{cli}` as root (or via dracdo) instead"
        ))
    }
}

fn install_one(root: &InstallRoot, client: &RepoClient, name: &str) -> Result<Vec<String>, String> {
    let index = client.load_cached()?;
    let source = RepoSource {
        client,
        index: &index,
    };
    if source.candidates(name, client.config.arch).is_empty() {
        return Err(format!("no package {name:?} in the index"));
    }
    let installed = install::list_installed(root)?;
    let rep = install::install_packages(
        root,
        &source,
        client.config.arch,
        installed,
        &[name.to_string()],
        false,
    )?;
    Ok(render_install_report(&rep, name))
}

fn group_install_one(
    root: &InstallRoot,
    client: &RepoClient,
    name: &str,
) -> Result<Vec<String>, String> {
    let index = client.load_cached()?;
    let groups = match client.load_cached_groups()? {
        Some(g) => g,
        None => {
            return Err(format!(
                "no groups file cached for {}/{} — run `dracpkg update` first (this repo may not publish groups)",
                index.channel,
                index.arch.as_str()
            ));
        }
    };
    let group = Group::find(&groups, name)
        .ok_or_else(|| format!("unknown group {name:?}"))?
        .clone();
    let source = RepoSource {
        client,
        index: &index,
    };
    for member in &group.packages {
        if source.candidates(member, client.config.arch).is_empty() {
            return Err(format!(
                "member {member:?} of group {name:?} is not in the index"
            ));
        }
    }
    let installed = install::list_installed(root)?;
    let rep = install::install_packages(
        root,
        &source,
        client.config.arch,
        installed,
        &group.packages,
        false,
    )?;
    Ok(render_install_report(&rep, &format!("group {name}")))
}

fn remove_one(root: &InstallRoot, name: &str) -> Result<Vec<String>, String> {
    let removed = install::remove_package(root, name)?;
    Ok(vec![format!(
        "removed {} {} ({} file(s))",
        removed.name,
        removed.version,
        removed.files.len()
    )])
}

fn group_remove_one(
    root: &InstallRoot,
    client: &RepoClient,
    name: &str,
) -> Result<Vec<String>, String> {
    let groups = match client.load_cached_groups()? {
        Some(g) => g,
        None => {
            return Err(format!(
                "no groups file cached for {}/{} — run `dracpkg update` first (this repo may not publish groups)",
                client.config.channel,
                client.config.arch.as_str()
            ));
        }
    };
    let group = Group::find(&groups, name)
        .ok_or_else(|| format!("unknown group {name:?}"))?
        .clone();
    let installed = install::list_installed(root)?;
    let removed = install::remove_group(root, &group, &installed)?;
    if removed.is_empty() {
        return Ok(vec![format!("group {name} is not installed")]);
    }
    let mut lines: Vec<String> = removed
        .iter()
        .map(|r| {
            format!(
                "removed {} {} ({} file(s))",
                r.name,
                r.version,
                r.files.len()
            )
        })
        .collect();
    lines.push(format!(
        "group {name} removed ({} package(s))",
        removed.len()
    ));
    Ok(lines)
}

/// Run one job in the worker thread: every path calls the
/// library and returns its real result (or its error verbatim).
fn run_job(root: &InstallRoot, config: &ClientConfig, job: Job) -> JobOutcome {
    let client = RepoClient::new(config.clone());
    let result = match &job {
        Job::Update => match client.update() {
            Ok(index) => Ok(vec![format!(
                "index updated: {} package(s), channel {}, arch {}",
                index.packages.len(),
                index.channel,
                index.arch.as_str()
            )]),
            Err(e) => Err(format!("update failed: {e}")),
        },
        Job::Install(name) => install_one(root, &client, name),
        Job::Remove(name) => remove_one(root, name),
        Job::GroupInstall(name) => group_install_one(root, &client, name),
        Job::GroupRemove(name) => group_remove_one(root, &client, name),
    };
    match result {
        Ok(lines) => JobOutcome::Ok(lines),
        Err(e) => JobOutcome::Err(e),
    }
}

/// Truncate the status-bar left text so it can never run into
/// the right text (the dracmon-tui lesson: a long left string
/// overwrites the right hints at 80 columns).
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
        "dracpkg tui — package manager",
        w.saturating_sub(2),
        bar,
    );
    // View tabs on row 1: the active view is drawn reversed.
    let views = [View::Installed, View::Available, View::Groups];
    let mut x: u16 = 1;
    for (i, v) in views.iter().enumerate() {
        let label = format!("{} {}", i + 1, v.title());
        let cell = if *v == app.view {
            Cell::new(' ', theme.fg, theme.bg).with_reverse()
        } else {
            Cell::new(' ', theme.dim, theme.bg)
        };
        buf.write_str(x, 1, &label, cell);
        x += label.chars().count() as u16 + 3;
    }
    // List area.
    let list_h = h.saturating_sub(4);
    let rows = app.rows();
    if rows.is_empty() {
        if let Some(note) = app.empty_note() {
            let dim = Cell::new(' ', theme.dim, theme.bg);
            buf.write_str_trunc(1, 3, &note, w.saturating_sub(2), dim);
        }
    } else {
        render_list(buf, Rect::new(0, 2, w, list_h), &rows, &mut app.list, theme);
    }
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &truncate_left(&app.status_left(), w, &app.status_right()),
        &app.status_right(),
        theme,
    );
    // Overlays.
    match &mut app.mode {
        Mode::Search(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Search available",
                &["Package name contains:"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::Confirm { kind, name } => {
            let (title, what) = match kind {
                ConfirmKind::RemovePackage => ("Remove package", format!("Remove {name}?")),
                ConfirmKind::RemoveGroup => ("Remove group", format!("Remove group {name}?")),
            };
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                title,
                &[&what, "Press y to remove, any other key cancels."],
                theme,
            );
        }
        Mode::Result {
            title,
            lines,
            scroll,
        } => {
            let title = format!("dracpkg tui — {title}");
            let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
            buf.fill_rect(0, 0, w, 1, bar);
            buf.write_str_trunc(1, 0, &title, w.saturating_sub(2), bar);
            let width = w.saturating_sub(2) as usize;
            let wrapped: Vec<String> = lines.iter().flat_map(|l| wrap_line(l, width)).collect();
            let total = text_view(
                buf,
                Rect::new(1, 2, w.saturating_sub(2), h.saturating_sub(4)),
                &wrapped,
                *scroll,
                theme,
            );
            *scroll = (*scroll).min(total.saturating_sub(1));
            status_bar(
                buf,
                Rect::new(0, h - 1, w, 1),
                "any key to continue",
                "",
                theme,
            );
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracpkg tui",
                &[
                    "1 / 2 / 3, Tab ............ Installed / Available / Groups",
                    "Up/Down, PgUp/PgDn ....... select package or group",
                    "/ ......................... search available packages",
                    "i ......................... install selected package / group",
                    "r ......................... remove selected package / group",
                    "u ......................... update the repo index",
                    "q, Ctrl+Q ................ quit",
                    "? ......................... this help",
                ],
                theme,
            );
        }
        Mode::Working { label } => {
            let frac = ((app.spinner % 20) as f32) / 20.0;
            let inner = dialog(buf, Rect::new(0, 0, w, h), "Working", &[label, ""], theme);
            progress_bar(
                buf,
                Rect::new(inner.x, inner.y + 3, inner.w, 1),
                frac,
                theme,
            );
        }
        Mode::List => {}
    }
}

/// Handle one key. Returns true when the app should quit.
fn handle_key(app: &mut App, key: Key) -> bool {
    // A running job owns the screen: keys are ignored until it
    // completes (quitting mid-install could leave a half-applied
    // package behind).
    if matches!(app.mode, Mode::Working { .. }) {
        return false;
    }
    let mode = std::mem::replace(&mut app.mode, Mode::List);
    match mode {
        Mode::List => match key {
            Key::Ctrl('q') | Key::Char('q') => return true,
            Key::Ctrl('h') | Key::Char('?') => app.mode = Mode::Help,
            Key::Tab => {
                let next = match app.view {
                    View::Installed => View::Available,
                    View::Available => View::Groups,
                    View::Groups => View::Installed,
                };
                app.set_view(next);
            }
            Key::Char('1') => app.set_view(View::Installed),
            Key::Char('2') => app.set_view(View::Available),
            Key::Char('3') => app.set_view(View::Groups),
            Key::Char('/') if app.view == View::Available => {
                app.mode = Mode::Search(TextField::new(&app.filter));
            }
            Key::Char('u') => {
                app.start_job(Job::Update, "updating index…".to_string());
            }
            Key::Char('i') => match app.view {
                View::Available => {
                    if let Some(pkg) = app.selected_available() {
                        let name = pkg.name.clone();
                        app.start_privileged(
                            Job::Install(name.clone()),
                            format!("installing {name}…"),
                            "install",
                            &format!("dracpkg install {name}"),
                        );
                    }
                }
                View::Groups => {
                    if let Some(group) = app.selected_group() {
                        let name = group.name.clone();
                        app.start_privileged(
                            Job::GroupInstall(name.clone()),
                            format!("installing group {name}…"),
                            "group install",
                            &format!("dracpkg group install {name}"),
                        );
                    }
                }
                View::Installed => {
                    app.flash = Some("switch to Available (2) to install".to_string());
                }
            },
            Key::Char('r') => match app.view {
                View::Installed => {
                    if let Some(pkg) = app.selected_installed() {
                        app.mode = Mode::Confirm {
                            kind: ConfirmKind::RemovePackage,
                            name: pkg.name.clone(),
                        };
                    }
                }
                View::Groups => {
                    if let Some(group) = app.selected_group() {
                        app.mode = Mode::Confirm {
                            kind: ConfirmKind::RemoveGroup,
                            name: group.name.clone(),
                        };
                    }
                }
                View::Available => {
                    app.flash = Some("select a package in Installed (1) to remove".to_string());
                }
            },
            Key::Up => app.list.up(),
            Key::Down => app.list.down(app.row_count()),
            Key::Home => app.list.home(),
            Key::End => app.list.end(app.row_count()),
            Key::PageUp => app.list.page_up(10),
            Key::PageDown => app.list.page_down(app.row_count(), 10),
            _ => {}
        },
        Mode::Search(mut field) => match key {
            Key::Escape => {}
            Key::Enter => {
                app.filter = field.text.trim().to_string();
                app.list.selected = 0;
                app.list.offset = 0;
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
        Mode::Confirm { kind, name } => match key {
            Key::Char('y') | Key::Char('Y') => match kind {
                ConfirmKind::RemovePackage => {
                    app.start_privileged(
                        Job::Remove(name.clone()),
                        format!("removing {name}…"),
                        "remove",
                        &format!("dracpkg remove {name}"),
                    );
                }
                ConfirmKind::RemoveGroup => {
                    app.start_privileged(
                        Job::GroupRemove(name.clone()),
                        format!("removing group {name}…"),
                        "group remove",
                        &format!("dracpkg group remove {name}"),
                    );
                }
            },
            _ => {}
        },
        Mode::Result {
            title,
            lines,
            scroll,
        } => match key {
            Key::Up => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll.saturating_sub(1),
                };
            }
            Key::Down => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll + 1,
                };
            }
            Key::PageUp => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll.saturating_sub(10),
                };
            }
            Key::PageDown => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll + 10,
                };
            }
            _ => {}
        },
        Mode::Help => {
            app.mode = Mode::List;
        }
        Mode::Working { label } => {
            app.mode = Mode::Working { label };
        }
    }
    false
}

pub fn run(args: TuiArgs) -> i32 {
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever else follows (the dracedit order).
    // `Terminal` restores termios on drop, so a load failure after
    // a successful enter still leaves the terminal clean.
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracpkg tui: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(args.root, args.config);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracpkg tui: {e}");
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
            eprintln!("dracpkg tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracpkg tui: write failed: {e}");
            return 1;
        }
        prev = next;
        if matches!(app.mode, Mode::Working { .. }) {
            app.spinner = app.spinner.wrapping_add(1);
            if let Some(rx) = &app.job_rx {
                if let Ok(outcome) = rx.try_recv() {
                    app.job_rx = None;
                    app.finish_job(outcome);
                }
            }
        }
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracpkg tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            if handle_key(&mut app, key) {
                term.leave();
                println!("PKG-QUIT-OK");
                return 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::Version as PkgVersion;
    use std::path::PathBuf;

    fn index_pkg(name: &str, version: &str) -> IndexPackage {
        IndexPackage {
            name: name.to_string(),
            version: PkgVersion::parse(version).unwrap(),
            arch: crate::manifest::Arch::X86_64,
            file: format!("pool/{name}_{version}_x86_64.drac"),
            sha256: "0".repeat(64),
            size: 100,
        }
    }

    #[test]
    fn filter_matches_name_substring_case_insensitively() {
        let pkgs = vec![
            index_pkg("appbar", "1.0.0"),
            index_pkg("libbar", "1.0.0"),
            index_pkg("baz", "1.0.0"),
        ];
        assert_eq!(filter_available(&pkgs, "").len(), 3);
        let names: Vec<&str> = filter_available(&pkgs, "bar")
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["appbar", "libbar"]);
        let names: Vec<&str> = filter_available(&pkgs, "APP")
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["appbar"]);
        assert!(filter_available(&pkgs, "zzz").is_empty());
    }

    #[test]
    fn render_install_report_lines() {
        let rep = InstallReport {
            installed: vec![("appbar".to_string(), PkgVersion::parse("1.0.0").unwrap())],
            upgraded: vec![(
                "libbar".to_string(),
                PkgVersion::parse("1.0.0").unwrap(),
                PkgVersion::parse("1.1.0").unwrap(),
            )],
            files_placed: 4,
            hooks: vec![],
            hook_failures: vec!["refresh-mime-database".to_string()],
        };
        let lines = render_install_report(&rep, "appbar");
        assert_eq!(lines[0], "installed appbar 1.0.0");
        assert_eq!(lines[1], "upgraded libbar 1.0.0 -> 1.1.0");
        assert_eq!(lines[2], "4 file(s) placed");
        assert_eq!(lines[3], "hook FAILED: refresh-mime-database");
        let empty = InstallReport {
            installed: vec![],
            upgraded: vec![],
            files_placed: 0,
            hooks: vec![],
            hook_failures: vec![],
        };
        assert_eq!(
            render_install_report(&empty, "appbar"),
            vec!["appbar is already installed"]
        );
    }

    #[test]
    fn wrap_line_wraps_on_words_and_splits_long_words() {
        assert_eq!(wrap_line("short", 80), vec!["short"]);
        assert_eq!(
            wrap_line("one two three four", 9),
            vec!["one two", "three", "four"]
        );
        assert_eq!(wrap_line("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn privilege_probe_accepts_writable_and_refuses_proc() {
        let dir = std::env::temp_dir().join("dracpkg-m5-probe");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = InstallRoot {
            root: dir.clone(),
            state_dir: dir.join("var/lib/dracpkg"),
        };
        assert!(dir_writable(&dir));
        assert!(privilege_refusal(&root, "install", "dracpkg install x").is_none());
        // /proc is read-only on every system: the probe must fail
        // there even for root, so this case is deterministic.
        assert!(!dir_writable(Path::new("/proc/1")));
        let ro = InstallRoot {
            root: PathBuf::from("/proc/1"),
            state_dir: dir.join("var/lib/dracpkg"),
        };
        let msg = privilege_refusal(&ro, "install", "dracpkg install x").unwrap();
        assert!(msg.contains("needs root"), "unexpected message: {msg}");
        assert!(
            msg.contains("dracpkg install x"),
            "unexpected message: {msg}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
