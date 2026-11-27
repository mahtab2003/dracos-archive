//! `dracnet tui` — the network manager front-end (Phase 8 M6).
//!
//! Wraps the `dracnet` library (never re-implements netlink):
//! interface list + status, profiles, DHCP/DNS state, firewall
//! status + toggle, offline mode. Every result shown is the
//! library's real result; a failed operation shows the library's
//! error verbatim. Long operations run in a worker thread so the
//! UI keeps animating its progress bar while netlink, DHCP or
//! `nft` runs.
//!
//! Privilege model (design decision 4): privileged operations
//! refuse cleanly as non-root. The TUI checks the effective uid
//! before starting a link/profile/firewall/offline job; a failed
//! check shows a dialog naming the CLI command to run instead
//! (`dracnet link set …`, `dracnet profile apply …`, …). The TUI
//! never embeds a password prompt of its own. Note the check is
//! the uid, not a probe: a non-root user with `CAP_NET_ADMIN`
//! could run the CLI, and the TUI would still refuse — that is
//! the safe direction for a front-end.
//!
//! After quitting it prints `NET-QUIT-OK` so the pty driver can
//! verify the loop from the transcript alone.

use crate::offline;
use crate::profile::{self, Profile};
use crate::wall::{self, WallConfig};
use crate::{Addr, Link, Netlink, Route};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    dialog, progress_bar, render_list, status_bar, text_view, ListItem, ListState, Rect,
};
use dractui::{KeyReader, Terminal};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

/// Arguments for the TUI: where profiles live and where the
/// resolver config is written (both honour the same environment
/// overrides as the CLI: `DRACNET_PROFILE_DIR`,
/// `DRACNET_RESOLV_CONF`).
pub struct TuiArgs {
    pub profile_dir: PathBuf,
    pub resolv_conf: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Interfaces,
    Profiles,
    Firewall,
}

impl View {
    fn title(self) -> &'static str {
        match self {
            View::Interfaces => "Interfaces",
            View::Profiles => "Profiles",
            View::Firewall => "Firewall",
        }
    }
}

enum Job {
    LinkSet { name: String, up: bool },
    ProfileApply { name: String },
    FirewallSet { on: bool },
    OfflineSet { on: bool },
}

enum JobOutcome {
    Ok(Vec<String>),
    Err(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmKind {
    FirewallOff,
    OfflineOn,
}

enum Mode {
    List,
    Confirm {
        kind: ConfirmKind,
        label: String,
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
    profile_dir: PathBuf,
    resolv_conf: PathBuf,
    view: View,
    links: Vec<Link>,
    addrs: Vec<Addr>,
    routes: Vec<Route>,
    profiles: Vec<(String, Result<Profile, String>)>,
    profiles_note: Option<String>,
    firewall: Option<bool>,
    offline: bool,
    dns: Vec<String>,
    firewall_rules: Vec<String>,
    list: ListState,
    firewall_scroll: usize,
    mode: Mode,
    flash: Option<String>,
    spinner: usize,
    job_rx: Option<Receiver<JobOutcome>>,
}

impl App {
    fn new(args: TuiArgs) -> App {
        let mut app = App {
            profile_dir: args.profile_dir,
            resolv_conf: args.resolv_conf,
            view: View::Interfaces,
            links: Vec::new(),
            addrs: Vec::new(),
            routes: Vec::new(),
            profiles: Vec::new(),
            profiles_note: None,
            firewall: None,
            offline: false,
            dns: Vec::new(),
            firewall_rules: wall::render(&WallConfig::default())
                .lines()
                .map(|l| l.to_string())
                .collect(),
            list: ListState::default(),
            firewall_scroll: 0,
            mode: Mode::List,
            flash: None,
            spinner: 0,
            job_rx: None,
        };
        app.reload();
        app
    }

    /// Re-read links, addresses, routes, profiles, firewall and
    /// offline state. Load failures become a flash note, never a
    /// fatal error: a TUI that cannot list profiles is still
    /// useful for browsing interfaces.
    fn reload(&mut self) {
        match Netlink::open() {
            Ok(mut nl) => {
                match nl.list_links() {
                    Ok(links) => self.links = links,
                    Err(e) => self.flash = Some(format!("link list failed: {e}")),
                }
                match nl.list_addrs(crate::sys::AF_UNSPEC) {
                    Ok(addrs) => self.addrs = addrs,
                    Err(e) => self.flash = Some(format!("address list failed: {e}")),
                }
                match nl.list_routes(crate::sys::AF_UNSPEC) {
                    Ok(routes) => self.routes = routes,
                    Err(e) => self.flash = Some(format!("route list failed: {e}")),
                }
                match offline::is_offline(&mut nl) {
                    Ok(off) => self.offline = off,
                    Err(e) => self.flash = Some(format!("offline check failed: {e}")),
                }
            }
            Err(e) => self.flash = Some(format!("netlink open failed: {e}")),
        }
        match profile::load_dir(&self.profile_dir) {
            Ok(entries) => {
                self.profiles = entries
                    .into_iter()
                    .map(|(name, r)| (name, r.map_err(|e| e.to_string())))
                    .collect();
                self.profiles_note = None;
            }
            Err(e) => {
                self.profiles.clear();
                self.profiles_note = Some(format!("profiles failed: {e}"));
            }
        }
        self.firewall = offline::firewall_up();
        self.dns = read_nameservers(&self.resolv_conf);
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
            View::Interfaces => self.links.len(),
            View::Profiles => self.profiles.len(),
            View::Firewall => 0,
        }
    }

    /// Rows for the current view, in display order.
    fn rows(&self) -> Vec<ListItem> {
        match self.view {
            View::Interfaces => self
                .links
                .iter()
                .map(|l| ListItem::new(&link_row(l)))
                .collect(),
            View::Profiles => self
                .profiles
                .iter()
                .map(|(name, r)| match r {
                    Ok(p) => ListItem::new(&profile_row(name, p)),
                    Err(e) => ListItem::new(&format!("{name}: parse error: {e}")),
                })
                .collect(),
            View::Firewall => Vec::new(),
        }
    }

    /// Empty-view note, if the current view has no rows.
    fn empty_note(&self) -> Option<String> {
        match self.view {
            View::Interfaces => {
                if self.links.is_empty() {
                    Some("no interfaces found".to_string())
                } else {
                    None
                }
            }
            View::Profiles => {
                if self.profiles.is_empty() {
                    Some(
                        self.profiles_note.clone().unwrap_or_else(|| {
                            "no profiles — see `dracnet profile list`".to_string()
                        }),
                    )
                } else {
                    None
                }
            }
            View::Firewall => None,
        }
    }

    fn selected_link(&self) -> Option<Link> {
        self.links.get(self.list.selected).cloned()
    }

    fn selected_profile(&self) -> Option<(String, Profile)> {
        let (name, r) = self.profiles.get(self.list.selected)?;
        r.as_ref().ok().map(|p| (name.clone(), p.clone()))
    }

    fn set_view(&mut self, view: View) {
        self.view = view;
        self.list.selected = 0;
        self.list.offset = 0;
    }

    fn start_job(&mut self, job: Job, label: String) {
        let (tx, rx) = mpsc::channel();
        let profile_dir = self.profile_dir.clone();
        let resolv_conf = self.resolv_conf.clone();
        std::thread::spawn(move || {
            let outcome = run_job(&profile_dir, &resolv_conf, job);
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
        match privilege_refusal(what, cli) {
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
        s.push_str(&format!(
            "{} interfaces · {} profiles · firewall {} · offline {}",
            self.links.len(),
            self.profiles.len(),
            firewall_state_word(self.firewall),
            if self.offline { "yes" } else { "no" }
        ));
        if !self.dns.is_empty() {
            s.push_str(&format!(" · dns {}", self.dns.join(",")));
        }
        s
    }

    fn status_right(&self) -> String {
        match self.view {
            View::Interfaces => "u up · d down · o offline · ? help · q quit".to_string(),
            View::Profiles => "p apply · o offline · ? help · q quit".to_string(),
            View::Firewall => "f toggle firewall · o offline · ? help · q quit".to_string(),
        }
    }
}

/// One interface row: `eth0 UP,BROADCAST,RUNNING mtu 1500 hw 52:54:00:12:34:56`.
pub fn link_row(l: &Link) -> String {
    let mtu = l
        .mtu
        .map(|m| m.to_string())
        .unwrap_or_else(|| "-".to_string());
    let hw = if l.hwaddr.is_empty() {
        "-".to_string()
    } else {
        hwaddr_string(&l.hwaddr)
    };
    format!(
        "{:<10} {:<32} mtu {} hw {}",
        l.name,
        l.flag_string(),
        mtu,
        hw
    )
}

/// Colon-separated lowercase hex, e.g. `52:54:00:12:34:56`.
pub fn hwaddr_string(hw: &[u8]) -> String {
    hw.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// One profile row: `home dhcp eth0 192.168.1.10/24`.
pub fn profile_row(name: &str, p: &Profile) -> String {
    let mode = match p.mode {
        profile::Mode::Dhcp => "dhcp",
        profile::Mode::Static => "static",
        profile::Mode::Off => "off",
    };
    let addr = p
        .address
        .map(|(a, n)| format!(" {a}/{n}"))
        .unwrap_or_default();
    format!("{name:<12} {mode:<7}{addr}", addr = addr.trim_start())
        .trim_end()
        .to_string()
}

/// Detail lines for the selected interface: its addresses, the
/// routes via it, and the DNS servers. Pure, so the e2e's
/// expectations and the unit tests share the shape.
pub fn interface_detail_lines(link: &Link, addrs: &[Addr], routes: &[Route]) -> Vec<String> {
    let mut out = Vec::new();
    let mine: Vec<&Addr> = addrs
        .iter()
        .filter(|a| a.index == link.index as u32)
        .collect();
    if mine.is_empty() {
        out.push("no addresses".to_string());
    } else {
        for a in mine {
            out.push(format!("addr {}/{}", a.address, a.prefixlen));
        }
    }
    let via: Vec<&Route> = routes
        .iter()
        .filter(|r| r.oif == Some(link.index as u32))
        .collect();
    for r in via {
        let dst = match r.dst {
            Some(d) => format!("{d}/{}", r.dst_len),
            None => "default".to_string(),
        };
        let gw = r.gateway.map(|g| format!(" via {g}")).unwrap_or_default();
        let metric = r.metric.map(|m| format!(" metric {m}")).unwrap_or_default();
        out.push(format!("route {dst}{gw}{metric}"));
    }
    out
}

/// Detail lines for the selected profile: gateway, DNS, Wi-Fi,
/// MTU — the fields the row does not show.
pub fn profile_detail_lines(p: &Profile) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("interface: {}", p.interface));
    out.push(format!(
        "mode: {}",
        match p.mode {
            profile::Mode::Dhcp => "dhcp",
            profile::Mode::Static => "static",
            profile::Mode::Off => "off",
        }
    ));
    if let Some((a, n)) = p.address {
        out.push(format!("address: {a}/{n}"));
    }
    if let Some(g) = p.gateway {
        out.push(format!("gateway: {g}"));
    }
    if !p.dns.is_empty() {
        out.push(format!(
            "dns: {}",
            p.dns
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(s) = &p.wifi_ssid {
        out.push(format!("wifi-ssid: {s}"));
    }
    if p.wifi_psk.is_some() {
        out.push("wifi-psk: (set)".to_string());
    }
    if let Some(m) = p.mtu {
        out.push(format!("mtu: {m}"));
    }
    out
}

/// Firewall state word for the status bar.
pub fn firewall_state_word(state: Option<bool>) -> &'static str {
    match state {
        Some(true) => "up",
        Some(false) => "down",
        None => "unknown",
    }
}

/// Nameserver lines from a resolv.conf-shaped file. Missing or
/// unreadable files give an empty list (the view shows no DNS
/// line rather than failing).
pub fn read_nameservers(path: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_nameservers(&text)
}

/// Parse `nameserver` lines out of resolv.conf text.
pub fn parse_nameservers(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            l.strip_prefix("nameserver")
                .map(|rest| rest.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect()
}

/// Refusal message for a privileged operation, naming the CLI
/// command to run instead — or None when the caller is root.
fn privilege_refusal(what: &str, cli: &str) -> Option<String> {
    if crate::sys::is_root() {
        None
    } else {
        Some(format!(
            "{what} needs root: run `{cli}` as root (or via dracdo) instead"
        ))
    }
}

/// Run one job in the worker thread: every path calls the
/// library and returns its real result (or its error verbatim).
fn run_job(profile_dir: &std::path::Path, resolv_conf: &std::path::Path, job: Job) -> JobOutcome {
    let result = match &job {
        Job::LinkSet { name, up } => {
            let mut nl = match Netlink::open() {
                Ok(nl) => nl,
                Err(e) => return JobOutcome::Err(e.to_string()),
            };
            match nl.link_set_up(name, *up) {
                Ok(()) => Ok(vec![format!(
                    "link {name} is {}",
                    if *up { "up" } else { "down" }
                )]),
                Err(e) => Err(e.to_string()),
            }
        }
        Job::ProfileApply { name } => {
            let prof =
                match profile::load_profile(&match profile::profile_path(profile_dir, name) {
                    Ok(p) => p,
                    Err(e) => return JobOutcome::Err(e.to_string()),
                }) {
                    Ok(p) => p,
                    Err(e) => return JobOutcome::Err(e.to_string()),
                };
            let mut nl = match Netlink::open() {
                Ok(nl) => nl,
                Err(e) => return JobOutcome::Err(e.to_string()),
            };
            match profile::apply(&mut nl, &prof) {
                Ok(applied) => {
                    let mut lines = applied.actions.clone();
                    if let Some(resolv) = &applied.resolv_conf {
                        match std::fs::write(resolv_conf, resolv) {
                            Ok(()) => {
                                lines.push(format!("-- wrote {} --", resolv_conf.display()));
                                lines.push(resolv.clone());
                            }
                            Err(e) => {
                                return JobOutcome::Err(format!(
                                    "profile applied, but writing {} failed: {e}",
                                    resolv_conf.display()
                                ));
                            }
                        }
                    }
                    Ok(lines)
                }
                Err(e) => Err(e.to_string()),
            }
        }
        Job::FirewallSet { on } => {
            if *on {
                let script = wall::render(&WallConfig::default());
                match wall::apply(&script) {
                    Ok(()) => Ok(vec![
                        "firewall applied: default-deny (SSH only, drops logged)".to_string(),
                    ]),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                match wall::remove() {
                    Ok(()) => Ok(vec![
                        "firewall removed: table inet dracwall deleted".to_string()
                    ]),
                    Err(e) => Err(e.to_string()),
                }
            }
        }
        Job::OfflineSet { on } => {
            let mut nl = match Netlink::open() {
                Ok(nl) => nl,
                Err(e) => return JobOutcome::Err(e.to_string()),
            };
            if *on {
                match offline::set_offline(&mut nl) {
                    Ok(steps) => {
                        let mut lines: Vec<String> =
                            steps.iter().map(|s| format!("offline: {s}")).collect();
                        lines.push("offline: all interfaces down (firewall stays up)".to_string());
                        Ok(lines)
                    }
                    Err(e) => Err(e.to_string()),
                }
            } else {
                let (applied, failures) = offline::restore(&mut nl, profile_dir);
                let mut lines = Vec::new();
                for (name, app) in &applied {
                    lines.push(format!("profile {name}:"));
                    lines.extend(app.actions.iter().cloned());
                    if let Some(resolv) = &app.resolv_conf {
                        if let Err(e) = std::fs::write(resolv_conf, resolv) {
                            lines.push(format!(
                                "profile {name}: writing {} failed: {e}",
                                resolv_conf.display()
                            ));
                        }
                    }
                }
                for (name, e) in &failures {
                    lines.push(format!("profile {name} failed: {e}"));
                }
                if failures.is_empty() {
                    lines.push(
                        "offline: off — network restored (VPN tunnels stay down until vpn up)"
                            .to_string(),
                    );
                    Ok(lines)
                } else {
                    Err(lines.join("\n"))
                }
            }
        }
    };
    match result {
        Ok(lines) => JobOutcome::Ok(lines),
        Err(e) => JobOutcome::Err(e),
    }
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
        "dracnet tui — network manager",
        w.saturating_sub(2),
        bar,
    );
    // View tabs on row 1: the active view is drawn reversed.
    let views = [View::Interfaces, View::Profiles, View::Firewall];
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
    // Main area: rows 2..h-2 are the list (or the firewall text),
    // row h-2 is the detail panel for the selected row.
    let list_h = h.saturating_sub(4);
    match app.view {
        View::Firewall => {
            let total = text_view(
                buf,
                Rect::new(1, 2, w.saturating_sub(2), list_h),
                &app.firewall_rules,
                app.firewall_scroll,
                theme,
            );
            app.firewall_scroll = app.firewall_scroll.min(total.saturating_sub(1));
            let dim = Cell::new(' ', theme.dim, theme.bg);
            buf.write_str_trunc(
                1,
                h - 2,
                &format!(
                    "firewall: {} — default-deny, SSH only, drops logged",
                    firewall_state_word(app.firewall)
                ),
                w.saturating_sub(2),
                dim,
            );
        }
        _ => {
            let rows = app.rows();
            if rows.is_empty() {
                if let Some(note) = app.empty_note() {
                    let dim = Cell::new(' ', theme.dim, theme.bg);
                    buf.write_str_trunc(1, 3, &note, w.saturating_sub(2), dim);
                }
            } else {
                render_list(buf, Rect::new(0, 2, w, list_h), &rows, &mut app.list, theme);
            }
            // Detail panel: one line per fact, clipped to the row.
            let dim = Cell::new(' ', theme.dim, theme.bg);
            let detail = match app.view {
                View::Interfaces => app
                    .selected_link()
                    .map(|l| interface_detail_lines(&l, &app.addrs, &app.routes).join(" · "))
                    .unwrap_or_default(),
                View::Profiles => app
                    .selected_profile()
                    .map(|(_, p)| profile_detail_lines(&p).join(" · "))
                    .unwrap_or_else(|| {
                        // A broken profile still shows its error.
                        app.profiles
                            .get(app.list.selected)
                            .and_then(|(_, r)| r.as_ref().err().cloned())
                            .unwrap_or_default()
                    }),
                View::Firewall => String::new(),
            };
            buf.write_str_trunc(1, h - 2, &detail, w.saturating_sub(2), dim);
        }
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
        Mode::Confirm { kind, label } => {
            let (title, what) = match kind {
                ConfirmKind::FirewallOff => (
                    "Turn firewall off",
                    format!(
                        "Remove the dracwall rules? Inbound traffic will no longer be filtered. {label}"
                    ),
                ),
                ConfirmKind::OfflineOn => (
                    "Go offline",
                    format!(
                        "Take every non-loopback interface down? The firewall stays up. {label}"
                    ),
                ),
            };
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                title,
                &[&what, "Press y to confirm, any other key cancels."],
                theme,
            );
        }
        Mode::Result {
            title,
            lines,
            scroll,
        } => {
            let title = format!("dracnet tui — {title}");
            let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
            // Clear the main area first: text_view only writes its
            // own lines, so a short result over a long list (or the
            // firewall ruleset) would otherwise leave the old
            // content showing through below it.
            buf.fill_rect(0, 1, w, h - 2, Cell::new(' ', theme.fg, theme.bg));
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
                "Help — dracnet tui",
                &[
                    "1 / 2 / 3, Tab ............ Interfaces / Profiles / Firewall",
                    "Up/Down, PgUp/PgDn ....... select interface or profile",
                    "u / d ..................... bring selected interface up / down",
                    "p ......................... apply selected profile",
                    "f ......................... turn the firewall on / off",
                    "o ......................... go offline / restore the network",
                    "r ......................... refresh",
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
    // completes (quitting mid-apply could leave the network
    // half-configured).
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
                    View::Interfaces => View::Profiles,
                    View::Profiles => View::Firewall,
                    View::Firewall => View::Interfaces,
                };
                app.set_view(next);
            }
            Key::Char('1') => app.set_view(View::Interfaces),
            Key::Char('2') => app.set_view(View::Profiles),
            Key::Char('3') => app.set_view(View::Firewall),
            Key::Char('r') => app.reload(),
            Key::Char('u') if app.view == View::Interfaces => {
                if let Some(link) = app.selected_link() {
                    let name = link.name.clone();
                    app.start_privileged(
                        Job::LinkSet {
                            name: name.clone(),
                            up: true,
                        },
                        format!("bringing {name} up…"),
                        "link up",
                        &format!("dracnet link set {name} up"),
                    );
                }
            }
            Key::Char('d') if app.view == View::Interfaces => {
                if let Some(link) = app.selected_link() {
                    let name = link.name.clone();
                    app.start_privileged(
                        Job::LinkSet {
                            name: name.clone(),
                            up: false,
                        },
                        format!("bringing {name} down…"),
                        "link down",
                        &format!("dracnet link set {name} down"),
                    );
                }
            }
            Key::Char('p') if app.view == View::Profiles => {
                if let Some((name, _)) = app.selected_profile() {
                    app.start_privileged(
                        Job::ProfileApply { name: name.clone() },
                        format!("applying profile {name}…"),
                        "profile apply",
                        &format!("dracnet profile apply {name}"),
                    );
                } else if app.profiles.get(app.list.selected).is_some() {
                    app.flash = Some("that profile failed to parse — fix it first".to_string());
                }
            }
            Key::Char('f') if app.view == View::Firewall => {
                if app.firewall == Some(true) {
                    app.mode = Mode::Confirm {
                        kind: ConfirmKind::FirewallOff,
                        label: String::new(),
                    };
                } else {
                    app.start_privileged(
                        Job::FirewallSet { on: true },
                        "applying firewall…".to_string(),
                        "firewall apply",
                        "dracnet wall apply",
                    );
                }
            }
            Key::Char('o') => {
                if app.offline {
                    app.start_privileged(
                        Job::OfflineSet { on: false },
                        "restoring network…".to_string(),
                        "offline off",
                        "dracnet offline off",
                    );
                } else {
                    app.mode = Mode::Confirm {
                        kind: ConfirmKind::OfflineOn,
                        label: String::new(),
                    };
                }
            }
            Key::Up => {
                if app.view == View::Firewall {
                    app.firewall_scroll = app.firewall_scroll.saturating_sub(1);
                } else {
                    app.list.up();
                }
            }
            Key::Down => {
                if app.view == View::Firewall {
                    app.firewall_scroll += 1;
                } else {
                    app.list.down(app.row_count());
                }
            }
            Key::Home => {
                if app.view == View::Firewall {
                    app.firewall_scroll = 0;
                } else {
                    app.list.home();
                }
            }
            Key::End => {
                if app.view == View::Firewall {
                    app.firewall_scroll = usize::MAX;
                } else {
                    app.list.end(app.row_count());
                }
            }
            Key::PageUp => {
                if app.view == View::Firewall {
                    app.firewall_scroll = app.firewall_scroll.saturating_sub(10);
                } else {
                    app.list.page_up(10);
                }
            }
            Key::PageDown => {
                if app.view == View::Firewall {
                    app.firewall_scroll += 10;
                } else {
                    app.list.page_down(app.row_count(), 10);
                }
            }
            _ => {}
        },
        Mode::Confirm { kind, .. } => match key {
            Key::Char('y') | Key::Char('Y') => match kind {
                ConfirmKind::FirewallOff => {
                    app.start_privileged(
                        Job::FirewallSet { on: false },
                        "removing firewall…".to_string(),
                        "firewall remove",
                        "dracnet wall apply",
                    );
                }
                ConfirmKind::OfflineOn => {
                    app.start_privileged(
                        Job::OfflineSet { on: true },
                        "going offline…".to_string(),
                        "offline on",
                        "dracnet offline on",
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
            eprintln!("dracnet tui: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(args);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracnet tui: {e}");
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
            eprintln!("dracnet tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracnet tui: write failed: {e}");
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
                eprintln!("dracnet tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            if handle_key(&mut app, key) {
                term.leave();
                println!("NET-QUIT-OK");
                return 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys;
    use std::net::{IpAddr, Ipv4Addr};

    fn link(name: &str, index: i32) -> Link {
        Link {
            index,
            name: name.to_string(),
            flags: sys::IFF_UP | sys::IFF_BROADCAST | sys::IFF_RUNNING | sys::IFF_MULTICAST,
            mtu: Some(1500),
            hwaddr: vec![0x52, 0x54, 0x00, 0x12, 0x34, 0x56],
            operstate: Some(6),
        }
    }

    #[test]
    fn hwaddr_string_formats_colon_hex() {
        assert_eq!(
            hwaddr_string(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]),
            "52:54:00:12:34:56"
        );
        assert_eq!(hwaddr_string(&[]), "");
    }

    #[test]
    fn link_row_shows_name_flags_mtu_hwaddr() {
        let row = link_row(&link("eth0", 2));
        assert!(row.contains("eth0"), "row: {row}");
        assert!(row.contains("UP,BROADCAST,RUNNING,MULTICAST"), "row: {row}");
        assert!(row.contains("mtu 1500"), "row: {row}");
        assert!(row.contains("52:54:00:12:34:56"), "row: {row}");
    }

    #[test]
    fn profile_row_shows_mode_and_address() {
        let p = Profile {
            interface: "eth0".to_string(),
            mode: profile::Mode::Static,
            address: Some((IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 24)),
            gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))),
            dns: vec![],
            wifi_ssid: None,
            wifi_psk: None,
            mtu: None,
        };
        let row = profile_row("home", &p);
        assert!(row.contains("home"), "row: {row}");
        assert!(row.contains("static"), "row: {row}");
        assert!(row.contains("192.168.1.10/24"), "row: {row}");
    }

    #[test]
    fn interface_detail_lines_cover_addrs_and_routes() {
        let l = link("eth0", 2);
        let addrs = vec![Addr {
            family: sys::AF_INET,
            prefixlen: 24,
            index: 2,
            address: IpAddr::V4(Ipv4Addr::new(10, 0, 2, 15)),
            label: Some("eth0".to_string()),
        }];
        let routes = vec![Route {
            family: sys::AF_INET,
            dst: None,
            dst_len: 0,
            gateway: Some(IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2))),
            oif: Some(2),
            metric: Some(100),
            table: sys::RT_TABLE_MAIN,
            protocol: sys::RTPROT_STATIC,
        }];
        let lines = interface_detail_lines(&l, &addrs, &routes);
        assert!(
            lines.iter().any(|x| x.contains("10.0.2.15/24")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|x| x.contains("default via 10.0.2.2")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|x| x.contains("metric 100")), "{lines:?}");
        // An interface with nothing shows the empty note, not a blank.
        let lo = Link {
            index: 1,
            name: "lo".into(),
            flags: sys::IFF_UP | sys::IFF_LOOPBACK,
            mtu: Some(65536),
            hwaddr: vec![],
            operstate: Some(0),
        };
        assert_eq!(
            interface_detail_lines(&lo, &addrs, &routes),
            vec!["no addresses".to_string()]
        );
    }

    #[test]
    fn parse_nameservers_reads_only_nameserver_lines() {
        let text = "# comment\nnameserver 8.8.8.8\nnameserver 1.1.1.1\nsearch example.com\n";
        assert_eq!(
            parse_nameservers(text),
            vec!["8.8.8.8".to_string(), "1.1.1.1".to_string()]
        );
        assert!(parse_nameservers("").is_empty());
        assert!(read_nameservers(std::path::Path::new("/nonexistent/resolv.conf")).is_empty());
    }

    #[test]
    fn firewall_state_word_covers_all_states() {
        assert_eq!(firewall_state_word(Some(true)), "up");
        assert_eq!(firewall_state_word(Some(false)), "down");
        assert_eq!(firewall_state_word(None), "unknown");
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
    fn privilege_refusal_matches_uid() {
        // This dev VM runs as root: the refusal must be absent.
        // The non-root branch is exercised by the e2e §H on the VPS.
        if crate::sys::is_root() {
            assert!(privilege_refusal("link up", "dracnet link set eth0 up").is_none());
        } else {
            let msg = privilege_refusal("link up", "dracnet link set eth0 up").unwrap();
            assert!(msg.contains("needs root"), "msg: {msg}");
            assert!(msg.contains("dracnet link set eth0 up"), "msg: {msg}");
        }
    }
}
