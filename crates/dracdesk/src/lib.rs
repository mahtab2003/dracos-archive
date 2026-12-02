//! `dracdesk` — the dracOS desktop shell, skeleton (Phase 12 M1).
//!
//! Offscreen render first (the greeter/lock/settings pattern): the top
//! panel + launcher window are drawn into an owned CPU buffer with
//! fontdue + DejaVu Sans and dumped as PNGs, so the screenshot gate
//! has shell images before any live Wayland work.
//!
//! Panel (top, below the 8 px ember bar): launcher button, 4 workspace
//! pills, local clock, tray, quick-settings button. Launcher window:
//! search field + app grid. The app list comes from `.desktop` files
//! in `/usr/share/dracos/applications` (freedesktop `Name=`/`Exec=`/
//! `Icon=` subset, parsed by hand); invalid files are listed as
//! skipped, never silently dropped. Icons come from the `dracicons`
//! theme (Phase 13 M1); an app with no icon mapping keeps the honest
//! letter tile as its fallback.
//!
//! NOT in this milestone: a live layer-shell client, launching apps
//! (clicking a tile does nothing yet — there is no input path), or
//! applying changes. Read-only by construction.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Top panel height, directly below the bar.
pub const PANEL_H: u32 = 40;
/// Panel top edge.
pub const PANEL_Y: u32 = BAR_H;
/// Number of workspaces.
pub const WORKSPACES: usize = 4;
/// Launcher window geometry (centred 640x440).
pub const LAUNCHER_X: u32 = 320;
pub const LAUNCHER_Y: u32 = 140;
pub const LAUNCHER_W: u32 = 640;
pub const LAUNCHER_H: u32 = 440;
/// Search field geometry inside the launcher window.
pub const SEARCH_X: u32 = 340;
pub const SEARCH_Y: u32 = 160;
pub const SEARCH_W: u32 = 600;
pub const SEARCH_H: u32 = 36;
/// App grid: tiles start here, 4 columns.
pub const GRID_X: u32 = 340;
pub const GRID_Y: u32 = 220;
pub const TILE_W: u32 = 120;
pub const TILE_H: u32 = 96;
pub const TILE_ICON: u32 = 64;
pub const GRID_COLS: usize = 4;
pub const GRID_DX: u32 = 140;
pub const GRID_DY: u32 = 116;
/// Notification centre / quick-settings panel geometry: right side,
/// below the top panel, same width for both (only one is open at a
/// time in this milestone).
pub const SIDE_PANEL_X: u32 = 880;
pub const SIDE_PANEL_Y: u32 = 56;
pub const SIDE_PANEL_W: u32 = 384;
pub const SIDE_PANEL_H: u32 = 400;
/// Notification rows: header 40 px, then rows of 84 px.
pub const NOTIF_ROW_H: u32 = 84;
pub const NOTIF_HEADER_H: u32 = 40;
/// Quick-settings rows: header 40 px, then rows of 56 px.
pub const QS_ROW_H: u32 = 56;
/// Maximum notifications kept in the centre (Phase 12 D8; the
/// on-disk store keeps up to `dracnotify::STORE_CAP`).
pub const NOTIF_CAP: usize = 20;

/// Default applications directory (freedesktop `.desktop` files).
pub fn default_apps_dir() -> PathBuf {
    PathBuf::from("/usr/share/dracos/applications")
}

/// Default font path (DejaVu Sans, same as greeter/lock/settings).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

/// One application, from one `.desktop` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub source: PathBuf,
}

/// `.desktop` files found in an applications directory. Invalid files
/// are never silently dropped: they are listed in `skipped` with the
/// reason.
#[derive(Debug, Clone)]
pub struct AppList {
    pub dir: PathBuf,
    /// Set when the directory itself could not be read.
    pub dir_error: Option<String>,
    pub apps: Vec<AppEntry>,
    /// (file name, reason) for files that are not usable apps.
    pub skipped: Vec<(String, String)>,
}

/// Parse one `.desktop` file's contents. A file needs non-empty
/// `Name=` and `Exec=` to be an app; `Icon=` is optional. The parser
/// is a line scan — no `[Desktop Entry]` section requirement.
pub fn parse_desktop(content: &str, source: &Path) -> Result<AppEntry, String> {
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut icon: Option<String> = None;
    for line in content.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Name=") {
            name = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Exec=") {
            exec = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Icon=") {
            icon = Some(v.trim().to_string());
        }
    }
    let name = name.filter(|n| !n.is_empty());
    let exec = exec.filter(|e| !e.is_empty());
    match (name, exec) {
        (Some(name), Some(exec)) => Ok(AppEntry {
            name,
            exec,
            icon,
            source: source.to_path_buf(),
        }),
        (None, _) => Err("missing Name=".to_string()),
        (_, None) => Err("missing Exec=".to_string()),
    }
}

/// Read every `*.desktop` file in `dir`, sorted by file name.
/// A missing/unreadable directory yields an empty list with
/// `dir_error` set — the launcher shows that, not a crash.
pub fn list_apps(dir: &Path) -> AppList {
    let mut list = AppList {
        dir: dir.to_path_buf(),
        dir_error: None,
        apps: Vec::new(),
        skipped: Vec::new(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            list.dir_error = Some(format!("cannot read {}: {e}", dir.display()));
            return list;
        }
    };
    let mut names: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
        .collect();
    names.sort();
    for path in names {
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                list.skipped.push((fname, format!("cannot read: {e}")));
                continue;
            }
        };
        match parse_desktop(&content, &path) {
            Ok(app) => list.apps.push(app),
            Err(e) => list.skipped.push((fname, e)),
        }
    }
    list
}

/// Civil date/time from seconds since the Unix epoch (Howard Hinnant's
/// algorithm). Returns (year, month, day, hour, minute, second), UTC.
pub fn civil_from_epoch(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (secs_of_day / 3600) as u32,
        ((secs_of_day % 3600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// Current UTC clock as `"HH:MM"`. UTC is the honest basis: no
/// timezone database exists in the guest yet (Phase 9 debt), so the
/// panel shows UTC until local-time support lands.
pub fn clock_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (_, _, _, h, m, _) = civil_from_epoch(secs);
    format!("{h:02}:{m:02}")
}

/// One notification. `received_at` is seconds since the Unix epoch
/// (UTC); the panel shows a relative age ("just now", "5m ago").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: u64,
    pub app: String,
    pub title: String,
    pub body: String,
    pub received_at: u64,
}

impl Notification {
    /// Relative age against `now_secs` (epoch seconds). Future
    /// timestamps (clock skew) read as "just now", never negative.
    pub fn age_text(&self, now_secs: u64) -> String {
        let age = now_secs.saturating_sub(self.received_at);
        if age < 60 {
            "just now".to_string()
        } else if age < 3600 {
            format!("{}m ago", age / 60)
        } else if age < 86_400 {
            format!("{}h ago", age / 3600)
        } else {
            format!("{}d ago", age / 86_400)
        }
    }
}

/// Notification centre (Phase 12 D8, persistence added in Phase
/// 13 M5 step 1b: the centre loads from / saves to the
/// `dracnotify` on-disk store, so notifications survive a shell
/// restart). Newest first when listed; the oldest item is evicted
/// once the cap is reached — the centre never grows unboundedly.
#[derive(Debug, Clone)]
pub struct NotificationCentre {
    pub items: Vec<Notification>,
    next_id: u64,
}

impl NotificationCentre {
    pub fn new() -> Self {
        NotificationCentre {
            items: Vec::new(),
            next_id: 1,
        }
    }

    /// Add a notification, returning its id. Evicts the oldest item
    /// when the cap would be exceeded.
    pub fn add(&mut self, app: &str, title: &str, body: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.items.push(Notification {
            id,
            app: app.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            received_at: now,
        });
        while self.items.len() > NOTIF_CAP {
            self.items.remove(0);
        }
        id
    }

    /// Add a notification with an explicit timestamp (tests / fixtures).
    pub fn add_at(&mut self, app: &str, title: &str, body: &str, received_at: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Notification {
            id,
            app: app.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            received_at,
        });
        while self.items.len() > NOTIF_CAP {
            self.items.remove(0);
        }
        id
    }

    /// Dismiss one notification by id. `false` means no such id —
    /// dismissing an unknown id is a no-op, never an error.
    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() < before
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// Newest first — the order the panel renders.
    pub fn list_newest(&self) -> Vec<&Notification> {
        self.items.iter().rev().collect()
    }

    /// Default on-disk store path (the `dracnotify` daemon's store).
    pub fn default_store_path() -> PathBuf {
        dracnotify::NotificationStore::default_path()
    }

    /// Persist the centre to the on-disk store at `path` (the
    /// daemon's store). The centre stays the source of truth; a
    /// failed save is reported, never silently swallowed by the
    /// caller — `DeskState::gather` loads best-effort instead.
    pub fn save_to_store(&self, path: &Path) -> Result<(), String> {
        let records: Vec<dracnotify::Notification> = self
            .items
            .iter()
            .map(|n| dracnotify::Notification::new(n.id, &n.app, &n.title, &n.body, n.received_at))
            .collect();
        dracnotify::NotificationStore::new(path).save(&records)
    }

    /// Load a centre from the on-disk store at `path`. A missing
    /// file loads empty; malformed lines are skipped by the store.
    /// Ids stay monotonic (`next_id` follows the stored max) and
    /// the centre cap still applies (oldest evicted).
    pub fn load_from_store(path: &Path) -> NotificationCentre {
        let (records, _) = dracnotify::NotificationStore::new(path).load();
        let mut centre = NotificationCentre {
            items: Vec::new(),
            next_id: 1,
        };
        for r in records {
            centre.next_id = centre.next_id.max(r.id + 1);
            centre.items.push(Notification {
                id: r.id,
                app: r.app,
                title: r.title,
                body: r.body,
                received_at: r.received_at,
            });
        }
        while centre.items.len() > NOTIF_CAP {
            centre.items.remove(0);
        }
        centre
    }
}

impl Default for NotificationCentre {
    fn default() -> Self {
        Self::new()
    }
}

/// Three canned notifications for fixtures / screenshots. Times are
/// relative to `now_secs` so the ages render deterministically.
pub fn fixture_notifications(now_secs: u64) -> NotificationCentre {
    let mut c = NotificationCentre::new();
    c.add_at(
        "Software Centre",
        "Updates available",
        "3 package updates are ready to install.",
        now_secs.saturating_sub(120),
    );
    c.add_at(
        "Files",
        "USB drive connected",
        "Backup drive mounted at /media/usb0.",
        now_secs.saturating_sub(3_600),
    );
    c.add_at(
        "Terminal",
        "Build finished",
        "dracwm built successfully in 1m 33s.",
        now_secs.saturating_sub(30),
    );
    c
}

/// State of one quick-settings toggle. `On`/`Off` only when a real
/// backend reports the state; anything without a backend is
/// `Unavailable` with the honest reason (design D2/M2: read-only
/// state where a backend exists, honestly-labelled stubs elsewhere).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QsState {
    On,
    Off,
    Unavailable(String),
}

/// Quick settings: Wi-Fi (probed from sysfs), Bluetooth (no backend
/// in dracOS yet — always an honestly-labelled stub in this phase),
/// brightness (probed from `/sys/class/backlight`, `None` = no device).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSettings {
    pub wifi: QsState,
    pub bluetooth: QsState,
    /// Brightness level 0–100, or `None` when no backlight exists.
    pub brightness: Option<u8>,
}

impl QuickSettings {
    /// Probe the real system: Wi-Fi from `/sys/class/net`,
    /// brightness from `/sys/class/backlight`.
    pub fn gather() -> Self {
        QuickSettings {
            wifi: probe_wifi(Path::new("/sys/class/net")),
            bluetooth: QsState::Unavailable("No Bluetooth backend yet".to_string()),
            brightness: probe_brightness(Path::new("/sys/class/backlight")),
        }
    }

    /// Fixture for screenshots: Wi-Fi on, Bluetooth unavailable,
    /// brightness 80%.
    pub fn fixture() -> Self {
        QuickSettings {
            wifi: QsState::On,
            bluetooth: QsState::Unavailable("No Bluetooth backend yet".to_string()),
            brightness: Some(80),
        }
    }

    /// One-line state text for a toggle (used by the panel render).
    pub fn wifi_label(&self) -> String {
        match &self.wifi {
            QsState::On => "On".to_string(),
            QsState::Off => "Off".to_string(),
            QsState::Unavailable(r) => r.clone(),
        }
    }
}

/// Probe Wi-Fi state under `net_root` (normally `/sys/class/net`):
/// the first interface with a `wireless` subdirectory is the Wi-Fi
/// device; its `operstate` file says up/down. No wireless interface
/// means no Wi-Fi device — `Unavailable`, never a guessed state.
pub fn probe_wifi(net_root: &Path) -> QsState {
    let entries = match fs::read_dir(net_root) {
        Ok(e) => e,
        Err(_) => return QsState::Unavailable("No Wi-Fi device".to_string()),
    };
    let mut names: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for iface in names {
        if !iface.join("wireless").exists() {
            continue;
        }
        let state = fs::read_to_string(iface.join("operstate"))
            .unwrap_or_default()
            .trim()
            .to_string();
        if state == "up" {
            return QsState::On;
        }
        return QsState::Off;
    }
    QsState::Unavailable("No Wi-Fi device".to_string())
}

/// Probe brightness under `backlight_root` (normally
/// `/sys/class/backlight`): the first device with `brightness` and
/// `max_brightness` files gives a 0–100 level. No device means
/// `None` — brightness is not simulated.
pub fn probe_brightness(backlight_root: &Path) -> Option<u8> {
    let entries = fs::read_dir(backlight_root).ok()?;
    let mut names: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for dev in names {
        let cur: u64 = fs::read_to_string(dev.join("brightness"))
            .ok()
            .and_then(|s| s.trim().parse().ok())?;
        let max: u64 = fs::read_to_string(dev.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse().ok())?;
        if max == 0 {
            continue;
        }
        return Some(((cur * 100) / max).min(100) as u8);
    }
    None
}

/// Truncate `s` to at most `max_chars` characters, adding "…" when
/// truncated, so panel text never overflows its row.
pub fn truncate_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Everything the shell shows, gathered once.
#[derive(Debug, Clone)]
pub struct DeskState {
    /// The theme the shell itself is drawn with (dark default).
    pub theme: Theme,
    /// Active workspace, 0-based, always < WORKSPACES.
    pub active_workspace: usize,
    /// Whether the launcher window is open.
    pub launcher_open: bool,
    /// Current launcher search query (substring filter on app name).
    pub search_query: String,
    pub apps: AppList,
    /// Clock text as drawn (local `HH:MM` via `dractime` — UTC
    /// when no zone is configured; see `clock_zone`).
    pub clock: String,
    /// Zone label for the clock (`"UTC"` or a zone name such as
    /// `"Asia/Karachi"`).
    pub clock_zone: String,
    /// Notifications (M2), loaded from the `dracnotify` on-disk
    /// store at gather time (Phase 13 M5 step 1b).
    pub notifications: NotificationCentre,
    /// Quick-settings state, probed at gather time (M2).
    pub qs: QuickSettings,
    /// Whether the notification centre panel is open.
    pub notif_open: bool,
    /// Whether the quick-settings panel is open.
    pub qs_open: bool,
}

impl DeskState {
    /// Gather live data: apps from `apps_dir`, local clock now,
    /// quick settings probed from sysfs. Notifications load from
    /// the `dracnotify` on-disk store when present (a missing store
    /// loads empty — the centre fills only from real events; M2
    /// step 1 has no producer yet, fixtures cover the render).
    pub fn gather(apps_dir: &Path) -> Self {
        let (clock, clock_zone) = dractime::clock_local_now();
        DeskState {
            theme: Theme::dark_default(),
            active_workspace: 0,
            launcher_open: false,
            search_query: String::new(),
            apps: list_apps(apps_dir),
            clock,
            clock_zone,
            notifications: NotificationCentre::load_from_store(
                &NotificationCentre::default_store_path(),
            ),
            qs: QuickSettings::gather(),
            notif_open: false,
            qs_open: false,
        }
    }

    /// Fixture state for tests / screenshots with canned data.
    pub fn fixture() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        DeskState {
            theme: Theme::dark_default(),
            active_workspace: 0,
            launcher_open: false,
            search_query: String::new(),
            apps: AppList {
                dir: PathBuf::from("/usr/share/dracos/applications"),
                dir_error: None,
                apps: fixture_apps(),
                skipped: vec![("broken.desktop".to_string(), "missing Exec=".to_string())],
            },
            clock: "12:00".to_string(),
            clock_zone: "UTC".to_string(),
            notifications: fixture_notifications(now),
            qs: QuickSettings::fixture(),
            notif_open: false,
            qs_open: false,
        }
    }

    /// Switch workspace. Out-of-range indices are rejected, never
    /// wrapped — a bad index is a bug, not a rotation.
    pub fn switch_workspace(&mut self, index: usize) -> Result<(), String> {
        if index >= WORKSPACES {
            return Err(format!(
                "workspace {index} out of range (0..{})",
                WORKSPACES
            ));
        }
        self.active_workspace = index;
        Ok(())
    }

    /// Apps matching the current search query (case-insensitive
    /// substring on the name). An empty query matches everything.
    pub fn filtered_apps(&self) -> Vec<&AppEntry> {
        let q = self.search_query.to_lowercase();
        self.apps
            .apps
            .iter()
            .filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q))
            .collect()
    }

    /// The app Return would launch: the first match of the current
    /// filter, or `None` when nothing matches. Launching never picks
    /// a hidden app — the user sees exactly this list.
    pub fn launch_selected(&self) -> Option<AppEntry> {
        if !self.launcher_open {
            return None;
        }
        self.filtered_apps().into_iter().next().cloned()
    }

    /// Y of a workspace pill's top edge (pills are 28 px, first at
    /// x=120).
    pub fn workspace_pill_x(index: usize) -> u32 {
        120 + index as u32 * 52
    }
}

/// One keyboard action the shell understands (the live client maps
/// xkb keysyms onto these; the mapping itself stays out of the lib so
/// the state machine is unit-testable without Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeskKey {
    /// Printable character (goes to the search field when open).
    Char(char),
    Backspace,
    Escape,
    Return,
    /// Workspace number key (0-based workspace index; the live
    /// client converts the pressed digit).
    Workspace(usize),
    /// Toggle the notification centre (F2 in the live client).
    Notifications,
    /// Toggle the quick-settings panel (F3 in the live client).
    QuickSettings,
}

impl DeskState {
    /// Apply one keyboard action. Returns the app to launch on
    /// Return (the first filtered app), or `None`.
    ///
    /// When the launcher is open, characters edit the search query,
    /// Backspace deletes, Escape closes it (and clears the query —
    /// reopening starts fresh), Return launches. F2 toggles the
    /// notification centre and F3 toggles quick settings; opening
    /// one closes the other. While a side panel is open only
    /// Escape / F2 / F3 act — the launcher is behind the panel, so
    /// typing and Return are dropped, never queued — and Escape
    /// closes the side panel first, the launcher second. When the
    /// launcher is closed, only Workspace keys do anything (digits
    /// switch workspace); typing with no launcher open is dropped,
    /// never queued.
    pub fn apply_key(&mut self, key: DeskKey) -> Option<AppEntry> {
        if self.launcher_open {
            if self.notif_open || self.qs_open {
                // Side panel open: only panel keys act.
                match key {
                    DeskKey::Escape => {
                        self.notif_open = false;
                        self.qs_open = false;
                        None
                    }
                    DeskKey::Notifications => {
                        self.qs_open = false;
                        self.notif_open = !self.notif_open;
                        None
                    }
                    DeskKey::QuickSettings => {
                        self.notif_open = false;
                        self.qs_open = !self.qs_open;
                        None
                    }
                    _ => None,
                }
            } else {
                match key {
                    DeskKey::Char(c) => {
                        self.search_query.push(c);
                        None
                    }
                    DeskKey::Backspace => {
                        self.search_query.pop();
                        None
                    }
                    DeskKey::Escape => {
                        self.launcher_open = false;
                        self.search_query.clear();
                        None
                    }
                    DeskKey::Return => self.launch_selected(),
                    DeskKey::Notifications => {
                        self.notif_open = true;
                        None
                    }
                    DeskKey::QuickSettings => {
                        self.qs_open = true;
                        None
                    }
                    DeskKey::Workspace(_) => None,
                }
            }
        } else {
            match key {
                DeskKey::Workspace(n) => {
                    let _ = self.switch_workspace(n);
                    None
                }
                _ => None,
            }
        }
    }

    /// Fill the notification centre + quick settings from the
    /// fixtures (the `--live --fixture` test path: the real system
    /// has no notification producer yet, so a live run would always
    /// show the empty centre — the caller labels the fixture as
    /// such). Apps + clock are left exactly as gathered.
    pub fn seed_fixtures(&mut self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.notifications = fixture_notifications(now);
        self.qs = QuickSettings::fixture();
    }
}

/// Split a `.desktop` `Exec=` value into (program, args): whitespace
/// split, freedesktop field codes (`%f` `%F` `%u` `%U` `%d` `%D` `%n`
/// `%N` `%i` `%c` `%k` `%v` `%m`) dropped — this shell passes no file
/// or URL arguments, so a field code is never a real argument. No
/// quoting or shell evaluation: an Exec line is a program plus plain
/// words, never a command line.
pub fn split_exec(exec: &str) -> (String, Vec<String>) {
    const FIELD_CODES: [&str; 13] = [
        "%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m",
    ];
    let mut words = exec.split_whitespace().filter(|w| !FIELD_CODES.contains(w));
    let program = words.next().unwrap_or_default().to_string();
    let args: Vec<String> = words.map(|w| w.to_string()).collect();
    (program, args)
}

/// Launch an app: fork + exec its `Exec=` value, detached (no wait),
/// stdio to /dev/null — a launched GUI app must not inherit the
/// shell's stdio or hold its pipes open. Fails when the program
/// cannot be spawned; the caller reports the failure and stays open.
pub fn launch_app(app: &AppEntry) -> Result<std::process::Child, String> {
    let (program, args) = split_exec(&app.exec);
    if program.is_empty() {
        return Err(format!("app {} has an empty Exec=", app.name));
    }
    std::process::Command::new(&program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot launch {} ({program}): {e}", app.name))
}

/// The five first-party apps the shell lists in fixtures. These are
/// the Phase 11/12 GUI apps by name; `dracfm-gui`, `dracterm` and
/// `dracstore-gui` do not exist as binaries yet (M3–M5), so the
/// fixture is a list of names, not a claim that they are installed.
/// Map an app to an icon name (Phase 13 D4): the `.desktop` `Icon=`
/// value wins when it names a known icon, else the app name maps by
/// keyword, else `None` (the caller keeps the letter tile).
pub fn icon_for_app(app: &AppEntry) -> Option<&'static str> {
    if let Some(icon) = &app.icon {
        if let Some(def) = dracicons::icon_def(icon) {
            return Some(def.name);
        }
    }
    let name = app.name.to_lowercase();
    // Keyword table, most specific first.
    for (keyword, icon) in [
        ("software centre", "store"),
        ("software center", "store"),
        ("text editor", "editor"),
        ("task manager", "task-manager"),
        ("file manager", "files"),
        ("image viewer", "image"),
        ("media player", "media"),
        ("pdf", "document"),
        ("document", "document"),
        ("archive", "archive"),
        ("calculator", "calculator"),
        ("calendar", "calendar"),
        ("contacts", "contacts"),
        ("screenshot", "screenshot"),
        ("clipboard", "clipboard"),
        ("character", "font"),
        ("font", "font"),
        ("keychain", "keychain"),
        ("network", "network"),
        ("update", "update"),
        ("backup", "backup"),
        ("settings", "settings"),
        ("terminal", "terminal"),
        ("files", "files"),
        ("editor", "editor"),
        ("store", "store"),
        ("music", "music"),
        ("video", "video"),
        ("mail", "mail"),
        ("browser", "network"),
        ("web", "network"),
        ("disk", "disk"),
        ("log", "log"),
        ("printer", "printer"),
        ("sound", "sound"),
        ("display", "display"),
        ("power", "power"),
        ("bluetooth", "bluetooth"),
        ("user", "user"),
        ("about", "about"),
        ("clock", "clock"),
        ("home", "home"),
        ("lock", "lock"),
        ("wifi", "wifi"),
        ("battery", "battery"),
        ("image", "image"),
        ("media", "media"),
        ("photo", "image"),
    ] {
        if name.contains(keyword) {
            return Some(icon);
        }
    }
    None
}

/// Blit a `size`×`size` ARGB icon buffer onto `frame` at (x, y).
fn blit_icon(frame: &mut Frame, x: u32, y: u32, icon: &[u32], size: u32) {
    for row in 0..size {
        for col in 0..size {
            let fx = x + col;
            let fy = y + row;
            if fx < frame.width && fy < frame.height {
                frame.pixels[(fy * frame.width + fx) as usize] = icon[(row * size + col) as usize];
            }
        }
    }
}

/// The letter tile: field square + the app's initial in accent.
/// Used when an app has no icon mapping (Phase 13 D4).
fn draw_letter_tile(
    frame: &mut Frame,
    font: &fontdue::Font,
    app: &AppEntry,
    tx: u32,
    ty: u32,
    field: u32,
    accent: u32,
) {
    fill_rect(frame, tx, ty, tx + TILE_ICON, ty + TILE_ICON, field);
    let initial = app.name.chars().next().unwrap_or('?').to_string();
    let iw = text_width(font, &initial, 32.0);
    draw_text(
        frame,
        font,
        &initial,
        32.0,
        tx as i32 + (TILE_ICON as i32 - iw) / 2,
        (ty + 44) as i32,
        accent,
    );
}

pub fn fixture_apps() -> Vec<AppEntry> {
    let dir = PathBuf::from("/usr/share/dracos/applications");
    vec![
        AppEntry {
            name: "Settings".to_string(),
            exec: "dracsettings-gui".to_string(),
            icon: None,
            source: dir.join("settings.desktop"),
        },
        AppEntry {
            name: "Files".to_string(),
            exec: "dracfm-gui".to_string(),
            icon: None,
            source: dir.join("files.desktop"),
        },
        AppEntry {
            name: "Terminal".to_string(),
            exec: "dracterm".to_string(),
            icon: None,
            source: dir.join("terminal.desktop"),
        },
        AppEntry {
            name: "Software Centre".to_string(),
            exec: "dracstore-gui".to_string(),
            icon: None,
            source: dir.join("store.desktop"),
        },
        AppEntry {
            name: "Text Editor".to_string(),
            exec: "dracedit".to_string(),
            icon: None,
            source: dir.join("editor.desktop"),
        },
    ]
}

/// Write the five fixture apps + two invalid files into `dir` (used
/// by the selftest when no real applications directory exists).
/// Returns the number of files written.
pub fn write_fixture_apps(dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut n = 0;
    for app in fixture_apps() {
        let fname = app
            .source
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = format!("[Desktop Entry]\nName={}\nExec={}\n", app.name, app.exec);
        fs::write(dir.join(fname), content)
            .map_err(|e| format!("cannot write fixture app: {e}"))?;
        n += 1;
    }
    fs::write(dir.join("broken.desktop"), "[Desktop Entry]\nName=Broken\n")
        .map_err(|e| format!("cannot write fixture app: {e}"))?;
    n += 1;
    fs::write(dir.join("empty.desktop"), "")
        .map_err(|e| format!("cannot write fixture app: {e}"))?;
    n += 1;
    Ok(n)
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/settings
/// frames.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Count pixels equal to `colour` inside the given rectangle.
    pub fn count_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) == colour {
                    n += 1;
                }
            }
        }
        n
    }

    /// Count pixels NOT equal to `colour` inside the given rectangle
    /// (antialiased text has few exact-colour pixels for thin glyphs,
    /// so "something was drawn here" is the robust check).
    pub fn count_not_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) != colour {
                    n += 1;
                }
            }
        }
        n
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.push(((p >> 16) & 0xFF) as u8);
            out.push(((p >> 8) & 0xFF) as u8);
            out.push((p & 0xFF) as u8);
            out.push(((p >> 24) & 0xFF) as u8);
        }
        out
    }
}

fn blend(dst: u32, colour: u32, coverage: u8) -> u32 {
    let a = coverage as u32;
    let inv = 255 - a;
    let mix = |s: u32, d: u32| (s * a + d * inv) / 255;
    let r = mix((colour >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = mix((colour >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = mix(colour & 0xFF, dst & 0xFF);
    0xFF000000 | (r << 16) | (g << 8) | b
}

/// Load a fontdue font from a path (DejaVu Sans in this phase).
pub fn load_font(path: &Path) -> Result<fontdue::Font, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read font {}: {e}", path.display()))?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(|e| format!("cannot parse font {}: {e}", path.display()))
}

fn draw_text(
    frame: &mut Frame,
    font: &fontdue::Font,
    text: &str,
    px: f32,
    mut x: i32,
    baseline_y: i32,
    colour: u32,
) {
    for c in text.chars() {
        let (m, cov) = font.rasterize(c, px);
        let ox = x + m.xmin;
        let oy = baseline_y - (m.ymin + m.height as i32);
        for row in 0..m.height {
            for col in 0..m.width {
                let coverage = cov[row * m.width + col];
                if coverage == 0 {
                    continue;
                }
                let px_x = ox + col as i32;
                let px_y = oy + row as i32;
                if px_x < 0 || px_y < 0 || px_x >= frame.width as i32 || px_y >= frame.height as i32
                {
                    continue;
                }
                let idx = (px_y * frame.width as i32 + px_x) as usize;
                frame.pixels[idx] = blend(frame.pixels[idx], colour, coverage);
            }
        }
        x += m.advance_width as i32;
    }
}

/// Pixel width of `text` at `px` (sum of advance widths).
pub fn text_width(font: &fontdue::Font, text: &str, px: f32) -> i32 {
    text.chars()
        .map(|c| font.rasterize(c, px).0.advance_width as i32)
        .sum()
}

fn fill_rect(frame: &mut Frame, x0: u32, y0: u32, x1: u32, y1: u32, colour: u32) {
    for y in y0..y1.min(frame.height) {
        for x in x0..x1.min(frame.width) {
            frame.pixels[(y * frame.width + x) as usize] = colour;
        }
    }
}

/// Draw the top panel (launcher button, workspace pills, clock, tray,
/// quick-settings button) onto `frame`.
fn draw_panel(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let selected = p.selected.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    fill_rect(frame, 0, PANEL_Y, frame.width, PANEL_Y + PANEL_H, surface);

    // Launcher button: "dracOS" + ember dot.
    draw_text(frame, font, "dracOS", 18.0, 16, (PANEL_Y + 27) as i32, text);
    fill_rect(frame, 96, PANEL_Y + 16, 104, PANEL_Y + 24, accent);

    // Workspace pills 1-4; the active one is filled + ember underline.
    for i in 0..WORKSPACES {
        let x = DeskState::workspace_pill_x(i);
        let label = format!("{}", i + 1);
        if i == state.active_workspace {
            fill_rect(frame, x, PANEL_Y + 6, x + 44, PANEL_Y + 34, selected);
            fill_rect(frame, x, PANEL_Y + 31, x + 44, PANEL_Y + 34, accent);
            draw_text(
                frame,
                font,
                &label,
                16.0,
                (x + 17) as i32,
                (PANEL_Y + 25) as i32,
                text,
            );
        } else {
            draw_text(
                frame,
                font,
                &label,
                16.0,
                (x + 17) as i32,
                (PANEL_Y + 25) as i32,
                muted,
            );
        }
    }

    // Clock, centred (UTC).
    let clock_w = text_width(font, &state.clock, 18.0);
    let clock_x = (frame.width as i32 - clock_w) / 2;
    draw_text(
        frame,
        font,
        &state.clock,
        18.0,
        clock_x,
        (PANEL_Y + 27) as i32,
        text,
    );

    // Tray (letter tiles again: no icon theme yet) + quick settings.
    draw_text(frame, font, "NET", 14.0, 1070, (PANEL_Y + 26) as i32, muted);
    draw_text(frame, font, "VOL", 14.0, 1120, (PANEL_Y + 26) as i32, muted);
    fill_rect(frame, 1170, PANEL_Y + 6, 1264, PANEL_Y + 34, selected);
    draw_text(frame, font, "QS", 16.0, 1206, (PANEL_Y + 25) as i32, text);
}

/// Draw the launcher window (search field + app grid) onto `frame`.
fn draw_launcher(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    fill_rect(
        frame,
        LAUNCHER_X,
        LAUNCHER_Y,
        LAUNCHER_X + LAUNCHER_W,
        LAUNCHER_Y + LAUNCHER_H,
        surface,
    );

    // Search field.
    fill_rect(
        frame,
        SEARCH_X,
        SEARCH_Y,
        SEARCH_X + SEARCH_W,
        SEARCH_Y + SEARCH_H,
        field,
    );
    if state.search_query.is_empty() {
        draw_text(
            frame,
            font,
            "Search apps...",
            18.0,
            (SEARCH_X + 12) as i32,
            (SEARCH_Y + 25) as i32,
            muted,
        );
    } else {
        draw_text(
            frame,
            font,
            &state.search_query,
            18.0,
            (SEARCH_X + 12) as i32,
            (SEARCH_Y + 25) as i32,
            text,
        );
    }

    // App grid: letter-tile icons + names, filtered by the query.
    let apps = state.filtered_apps();
    for (i, app) in apps.iter().enumerate() {
        let col = (i % GRID_COLS) as u32;
        let row = (i / GRID_COLS) as u32;
        let tx = GRID_X + col * GRID_DX;
        let ty = GRID_Y + row * GRID_DY;
        // Tile: real icon when the app maps to one, else the letter
        // tile (the honest fallback — Phase 13 D4).
        match icon_for_app(app) {
            Some(name) => {
                if let Some(icon) = dracicons::draw_icon(name, TILE_ICON, accent, field) {
                    blit_icon(frame, tx, ty, &icon, TILE_ICON);
                } else {
                    draw_letter_tile(frame, font, app, tx, ty, field, accent);
                }
            }
            None => draw_letter_tile(frame, font, app, tx, ty, field, accent),
        }
        // Name below the tile, centred on the tile column.
        let nw = text_width(font, &app.name, 14.0);
        let nx = tx as i32 + (TILE_W as i32 - nw) / 2 - 10;
        draw_text(
            frame,
            font,
            &app.name,
            14.0,
            nx,
            (ty + TILE_H - 6) as i32,
            text,
        );
    }

    // Footer: app count, or the honest empty states.
    let footer_y = LAUNCHER_Y + LAUNCHER_H - 24;
    let footer = if let Some(e) = &state.apps.dir_error {
        format!("Applications directory unreadable: {e}")
    } else if state.apps.apps.is_empty() {
        "(no applications found)".to_string()
    } else if apps.is_empty() {
        format!("(no apps match \"{}\")", state.search_query)
    } else if apps.len() == 1 {
        "1 app".to_string()
    } else {
        format!("{} apps", apps.len())
    };
    draw_text(
        frame,
        font,
        &footer,
        14.0,
        (LAUNCHER_X + 20) as i32,
        footer_y as i32,
        muted,
    );
}

/// Draw the notification centre panel (right side, below the top
/// panel): header with the count, newest-first rows (app, title,
/// body, age), footer hint. An empty centre says so honestly.
fn draw_notif_panel(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();

    let (x0, y0) = (SIDE_PANEL_X, SIDE_PANEL_Y);
    let (x1, y1) = (x0 + SIDE_PANEL_W, y0 + SIDE_PANEL_H);
    fill_rect(frame, x0, y0, x1, y1, surface);
    // Header underline.
    fill_rect(
        frame,
        x0,
        y0 + NOTIF_HEADER_H,
        x1,
        y0 + NOTIF_HEADER_H + 1,
        field,
    );

    let count = state.notifications.count();
    let header = if count == 1 {
        "Notifications (1)".to_string()
    } else {
        format!("Notifications ({count})")
    };
    draw_text(
        frame,
        font,
        &header,
        18.0,
        (x0 + 16) as i32,
        (y0 + 27) as i32,
        text,
    );

    if count == 0 {
        draw_text(
            frame,
            font,
            "(no notifications yet)",
            16.0,
            (x0 + 16) as i32,
            (y0 + 80) as i32,
            muted,
        );
        return;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let max_rows = ((SIDE_PANEL_H - NOTIF_HEADER_H - 32) / NOTIF_ROW_H) as usize;
    for (i, n) in state
        .notifications
        .list_newest()
        .iter()
        .take(max_rows)
        .enumerate()
    {
        let ry = y0 + NOTIF_HEADER_H + 8 + i as u32 * NOTIF_ROW_H;
        // Row separator (skip before the first row).
        if i > 0 {
            fill_rect(frame, x0 + 16, ry - 4, x1 - 16, ry - 3, field);
        }
        // App + age on the first line, title, then body.
        draw_text(
            frame,
            font,
            &n.app,
            13.0,
            (x0 + 16) as i32,
            (ry + 15) as i32,
            muted,
        );
        let age = n.age_text(now);
        let aw = text_width(font, &age, 13.0);
        draw_text(
            frame,
            font,
            &age,
            13.0,
            x1 as i32 - 16 - aw,
            (ry + 15) as i32,
            muted,
        );
        draw_text(
            frame,
            font,
            &truncate_str(&n.title, 30),
            16.0,
            (x0 + 16) as i32,
            (ry + 38) as i32,
            text,
        );
        draw_text(
            frame,
            font,
            &truncate_str(&n.body, 44),
            14.0,
            (x0 + 16) as i32,
            (ry + 60) as i32,
            muted,
        );
    }
    // Footer: how many are shown, and the dismiss hint.
    let shown = count.min(max_rows);
    let footer = if count > shown {
        format!("Showing {shown} of {count} — Clear all")
    } else {
        "Clear all".to_string()
    };
    draw_text(
        frame,
        font,
        &footer,
        13.0,
        (x0 + 16) as i32,
        (y1 - 12) as i32,
        muted,
    );
}

/// Draw one quick-settings row: label left, state pill right. The
/// pill is a filled square (no text inside it — the label sits left
/// of it, so pixel checks can sample the pill corner without landing
/// on a glyph). `Unavailable` rows show the reason as muted text.
fn draw_qs_row(
    frame: &mut Frame,
    font: &fontdue::Font,
    state: &DeskState,
    label: &str,
    qs_state: &QsState,
    y: u32,
) {
    let p = &state.theme.palette;
    let field = p.field.to_argb();
    let selected = p.selected.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    let (x0, x1) = (SIDE_PANEL_X, SIDE_PANEL_X + SIDE_PANEL_W);
    draw_text(
        frame,
        font,
        label,
        16.0,
        (x0 + 16) as i32,
        (y + 34) as i32,
        text,
    );
    // State pill: 28x28 at the row's right end.
    let px0 = x1 - 44;
    let pill = match qs_state {
        QsState::On => accent,
        QsState::Off => selected,
        QsState::Unavailable(_) => field,
    };
    fill_rect(frame, px0, y + 14, px0 + 28, y + 42, pill);
    match qs_state {
        QsState::On => {
            draw_text(
                frame,
                font,
                "On",
                14.0,
                px0 as i32 - 40,
                (y + 34) as i32,
                text,
            );
        }
        QsState::Off => {
            draw_text(
                frame,
                font,
                "Off",
                14.0,
                px0 as i32 - 40,
                (y + 34) as i32,
                text,
            );
        }
        QsState::Unavailable(reason) => {
            let rw = text_width(font, reason, 13.0);
            draw_text(
                frame,
                font,
                reason,
                13.0,
                px0 as i32 - 12 - rw,
                (y + 34) as i32,
                muted,
            );
        }
    }
}

/// Draw the quick-settings panel: Wi-Fi / Bluetooth rows plus a
/// brightness slider (filled bar + percent), or the honest "no
/// backlight device" line when the probe found none.
fn draw_qs_panel(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    let (x0, y0) = (SIDE_PANEL_X, SIDE_PANEL_Y);
    let x1 = x0 + SIDE_PANEL_W;
    fill_rect(frame, x0, y0, x1, y0 + SIDE_PANEL_H, surface);
    fill_rect(
        frame,
        x0,
        y0 + NOTIF_HEADER_H,
        x1,
        y0 + NOTIF_HEADER_H + 1,
        field,
    );
    draw_text(
        frame,
        font,
        "Quick Settings",
        18.0,
        (x0 + 16) as i32,
        (y0 + 27) as i32,
        text,
    );

    let mut y = y0 + NOTIF_HEADER_H + 8;
    draw_qs_row(frame, font, state, "Wi-Fi", &state.qs.wifi, y);
    y += QS_ROW_H;
    draw_qs_row(frame, font, state, "Bluetooth", &state.qs.bluetooth, y);
    y += QS_ROW_H;

    // Brightness row.
    draw_text(
        frame,
        font,
        "Brightness",
        16.0,
        (x0 + 16) as i32,
        (y + 34) as i32,
        text,
    );
    match state.qs.brightness {
        Some(level) => {
            // Track + filled proportion, then the percent.
            let tx0 = x0 + 16;
            let tx1 = x1 - 80;
            fill_rect(frame, tx0, y + 44, tx1, y + 52, field);
            let fill_w = (tx1 - tx0) * level as u32 / 100;
            if fill_w > 0 {
                fill_rect(frame, tx0, y + 44, tx0 + fill_w, y + 52, accent);
            }
            draw_text(
                frame,
                font,
                &format!("{level}%"),
                14.0,
                tx1 as i32 + 12,
                (y + 56) as i32,
                text,
            );
        }
        None => {
            draw_text(
                frame,
                font,
                "No backlight device",
                13.0,
                (x0 + 16) as i32,
                (y + 56) as i32,
                muted,
            );
        }
    }
}

/// Render the desktop frame (panel + wallpaper wordmark, no launcher).
pub fn render_desktop(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_desktop_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_desktop_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);
    draw_panel(&mut frame, font, state);

    // Wallpaper wordmark, centred, muted.
    let word = "dracOS";
    let ww = text_width(font, word, 64.0);
    draw_text(
        &mut frame,
        font,
        word,
        64.0,
        (width as i32 - ww) / 2,
        (height / 2 + 20) as i32,
        muted,
    );
    // Side panels (M2), drawn last so they sit above the wallpaper.
    // The launcher (when open) is drawn over these by render_launcher.
    if state.notif_open {
        draw_notif_panel(&mut frame, font, state);
    }
    if state.qs_open {
        draw_qs_panel(&mut frame, font, state);
    }
    frame
}

/// Render the desktop frame with the notification centre open.
pub fn render_notifications(state: &DeskState, font: &fontdue::Font) -> Frame {
    let mut s = state.clone();
    s.notif_open = true;
    render_desktop(&s, font)
}

/// Render the desktop frame with the quick-settings panel open.
pub fn render_quick_settings(state: &DeskState, font: &fontdue::Font) -> Frame {
    let mut s = state.clone();
    s.qs_open = true;
    render_desktop(&s, font)
}

/// Render the desktop frame with the launcher window open.
pub fn render_launcher(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_launcher_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_launcher_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    // The launcher surface never paints a side panel: the panel has
    // its own fullscreen layer surface (topmost) — painting it here
    // would put a partial panel under the launcher window.
    let mut plain = state.clone();
    plain.notif_open = false;
    plain.qs_open = false;
    let mut frame = render_desktop_sized(&plain, font, width, height);
    draw_launcher(&mut frame, font, state);
    frame
}

/// Render just the top strip (ember bar + panel, no wordmark) at the
/// given size. The live client's panel layer surface is exactly
/// `BAR_H + PANEL_H` tall; rendering the desktop frame there would
/// draw the wordmark over the panel, so the panel gets its own
/// render. The launcher layer surface is fullscreen and uses
/// `render_launcher_sized`.
pub fn render_panel(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_panel_sized(state, font, WIDTH, BAR_H + PANEL_H)
}

pub fn render_panel_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);
    draw_panel(&mut frame, font, state);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    #[test]
    fn clock_known_epochs() {
        // 1970-01-01 00:00:00 UTC, 12:00:00, 23:59:59, 2023-11-14 22:13:20 UTC.
        assert_eq!(civil_from_epoch(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_epoch(43_200), (1970, 1, 1, 12, 0, 0));
        assert_eq!(civil_from_epoch(86_399), (1970, 1, 1, 23, 59, 59));
        assert_eq!(civil_from_epoch(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }

    #[test]
    fn clock_format_is_hh_mm() {
        let c = clock_utc_now();
        assert_eq!(c.len(), 5);
        assert_eq!(c.as_bytes()[2], b':');
    }

    #[test]
    fn workspace_switch_and_reject() {
        let mut s = DeskState::fixture();
        assert_eq!(s.active_workspace, 0);
        assert!(s.switch_workspace(3).is_ok());
        assert_eq!(s.active_workspace, 3);
        assert!(s.switch_workspace(4).is_err());
        assert!(s.switch_workspace(99).is_err());
        assert_eq!(s.active_workspace, 3);
    }

    #[test]
    fn search_filter_matches() {
        let mut s = DeskState::fixture();
        assert_eq!(s.filtered_apps().len(), 5);
        s.search_query = "set".to_string();
        let names: Vec<&str> = s.filtered_apps().iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Settings"]);
        s.search_query = "T".to_string();
        let names: Vec<&str> = s.filtered_apps().iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"Terminal"));
        assert!(names.contains(&"Text Editor"));
        assert!(names.contains(&"Software Centre"));
        s.search_query = "zzz".to_string();
        assert!(s.filtered_apps().is_empty());
    }

    #[test]
    fn parse_desktop_valid_and_icon() {
        let src = PathBuf::from("/x/settings.desktop");
        let app = parse_desktop(
            "[Desktop Entry]\nName=Settings\nExec=dracsettings-gui\nIcon=settings\n",
            &src,
        )
        .expect("valid desktop file");
        assert_eq!(app.name, "Settings");
        assert_eq!(app.exec, "dracsettings-gui");
        assert_eq!(app.icon.as_deref(), Some("settings"));
    }

    #[test]
    fn parse_desktop_rejects_missing_keys() {
        let src = PathBuf::from("/x/a.desktop");
        assert!(parse_desktop("[Desktop Entry]\nName=Only\n", &src).is_err());
        assert!(parse_desktop("[Desktop Entry]\nExec=only\n", &src).is_err());
        assert!(parse_desktop("", &src).is_err());
        assert!(parse_desktop("Name=  \nExec=x\n", &src).is_err());
    }

    #[test]
    fn live_installer_desktop_entry_parses() {
        // The Phase 14 M3 launcher entry, read from the repo tree
        // (cargo runs this crate's tests with cwd = crates/dracdesk):
        // it must parse as the "Install dracOS" app, launch the live
        // installer, and carry no Icon= — dracicons has no installer
        // glyph and no keyword matches the name, so the shell draws
        // the letter tile (icon_for_app returns None).
        let path = PathBuf::from("../../etc/dracos/applications/dracinstall-gui.desktop");
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let app = parse_desktop(&content, &path).expect("installer entry must parse");
        assert_eq!(app.name, "Install dracOS");
        assert_eq!(app.exec, "/usr/bin/dracinstall-gui --live");
        assert_eq!(app.icon, None);
        assert_eq!(icon_for_app(&app), None);
        let list = list_apps(&PathBuf::from("../../etc/dracos/applications"));
        assert!(list.dir_error.is_none());
        assert!(list.skipped.is_empty(), "skipped: {:?}", list.skipped);
        assert!(
            list.apps
                .iter()
                .any(|a| a.name == "Install dracOS" && a.exec == "/usr/bin/dracinstall-gui --live"),
            "installer entry missing from the applications dir: {:?}",
            list.apps.iter().map(|a| &a.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn list_apps_sorts_and_skips() {
        let dir = std::env::temp_dir().join("dracdesk-test-apps");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.desktop"), "Name=B App\nExec=b\n").unwrap();
        fs::write(dir.join("a.desktop"), "Name=A App\nExec=a\nIcon=a\n").unwrap();
        fs::write(dir.join("bad.desktop"), "Name=No Exec\n").unwrap();
        fs::write(dir.join("notes.txt"), "Name=Not An App\nExec=no\n").unwrap();
        let list = list_apps(&dir);
        assert!(list.dir_error.is_none());
        assert_eq!(list.apps.len(), 2);
        assert_eq!(list.apps[0].name, "A App");
        assert_eq!(list.apps[1].name, "B App");
        assert_eq!(list.skipped.len(), 1);
        assert_eq!(list.skipped[0].0, "bad.desktop");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_apps_missing_dir_is_honest() {
        let list = list_apps(&PathBuf::from("/nonexistent-dracdesk-apps"));
        assert!(list.dir_error.is_some());
        assert!(list.apps.is_empty());
    }

    #[test]
    fn fixture_apps_five_with_one_skipped() {
        let s = DeskState::fixture();
        assert_eq!(s.apps.apps.len(), 5);
        assert_eq!(s.apps.skipped.len(), 1);
    }

    #[test]
    fn desktop_frame_pixels() {
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_desktop(&s, &font);
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        assert_eq!(f.pixel(WIDTH / 2, 28), p.surface.to_argb());
        // Active workspace pill 1 is filled with the selected colour.
        // x+38 is past the digit glyph, so no glyph pixel can land
        // on the sampled point (the M6 settings lesson).
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(0) + 38, 28),
            p.selected.to_argb()
        );
        // Inactive pill 2 is bare panel surface at its centre.
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(1) + 38, 28),
            p.surface.to_argb()
        );
        // Clock text sits on the panel.
        assert!(f.count_not_in(p.surface.to_argb(), 600, 14, 680, 42) > 0);
        // Wallpaper wordmark in the middle of the desktop.
        assert!(f.count_not_in(p.background.to_argb(), 500, 330, 780, 400) > 0);
    }

    #[test]
    fn launcher_frame_pixels() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        let f = render_launcher(&s, &font);
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        // Search field is the field colour. Sample near the right
        // end: the placeholder/query text starts at the left, so a
        // left sample can land on a glyph pixel (the M6 lesson).
        assert_eq!(
            f.pixel(SEARCH_X + SEARCH_W - 20, SEARCH_Y + 18),
            p.field.to_argb()
        );
        // First tile (Settings, "S") is field-coloured at its corner.
        assert_eq!(f.pixel(GRID_X + 4, GRID_Y + 4), p.field.to_argb());
        // Second tile exists (Files) — its corner is field-coloured too.
        assert_eq!(f.pixel(GRID_X + GRID_DX + 4, GRID_Y + 4), p.field.to_argb());
        // App name text below the first tile.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                GRID_X,
                GRID_Y + 72,
                GRID_X + 120,
                GRID_Y + 92
            ) > 0
        );
    }

    #[test]
    fn launcher_filtered_frame_hides_non_matches() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        let f = render_launcher(&s, &font);
        let p = &s.theme.palette;
        // Only Settings remains: first tile present, second tile slot bare.
        assert_eq!(f.pixel(GRID_X + 4, GRID_Y + 4), p.field.to_argb());
        assert_eq!(
            f.pixel(GRID_X + GRID_DX + 4, GRID_Y + 4),
            p.surface.to_argb()
        );
        // Query text is drawn in the search field.
        assert!(
            f.count_not_in(
                p.field.to_argb(),
                SEARCH_X + 12,
                SEARCH_Y + 8,
                SEARCH_X + 100,
                SEARCH_Y + 28
            ) > 0
        );
    }

    #[test]
    fn icon_for_app_maps_all_fixture_apps() {
        for app in fixture_apps() {
            let icon = icon_for_app(&app);
            assert!(icon.is_some(), "{} has no icon mapping", app.name);
            assert!(dracicons::icon_def(icon.unwrap()).is_some());
        }
        assert_eq!(icon_for_app(&fixture_apps()[0]), Some("settings"));
        assert_eq!(icon_for_app(&fixture_apps()[1]), Some("files"));
        assert_eq!(icon_for_app(&fixture_apps()[2]), Some("terminal"));
        assert_eq!(icon_for_app(&fixture_apps()[3]), Some("store"));
        assert_eq!(icon_for_app(&fixture_apps()[4]), Some("editor"));
    }

    #[test]
    fn icon_for_app_unknown_app_returns_none() {
        let app = AppEntry {
            name: "Marker".to_string(),
            exec: "marker".to_string(),
            icon: None,
            source: PathBuf::from("marker.desktop"),
        };
        assert_eq!(icon_for_app(&app), None);
    }

    #[test]
    fn icon_for_app_icon_field_wins_when_known() {
        let mut app = fixture_apps().into_iter().next().unwrap();
        app.icon = Some("calculator".to_string());
        assert_eq!(icon_for_app(&app), Some("calculator"));
        // Unknown Icon= falls through to the name mapping.
        app.icon = Some("no-such-icon".to_string());
        assert_eq!(icon_for_app(&app), Some("settings"));
    }

    #[test]
    fn render_at_guest_size_completes() {
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_desktop_sized(&s, &font, 1024, 768);
        assert_eq!((f.width, f.height), (1024, 768));
        let f2 = render_launcher_sized(&s, &font, 1024, 768);
        assert_eq!((f2.width, f2.height), (1024, 768));
    }

    #[test]
    fn panel_frame_pixels() {
        // The live client's panel surface is 48 px tall: bar + panel,
        // no wordmark, clock + pills intact.
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_panel_sized(&s, &font, WIDTH, BAR_H + PANEL_H);
        assert_eq!((f.width, f.height), (WIDTH, BAR_H + PANEL_H));
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        assert_eq!(f.pixel(1000, 28), p.surface.to_argb());
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(0) + 38, 28),
            p.selected.to_argb()
        );
        assert!(f.count_not_in(p.surface.to_argb(), 600, 14, 680, 42) > 0);
    }

    #[test]
    fn apply_key_types_and_filters_when_open() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        assert!(s.apply_key(DeskKey::Char('s')).is_none());
        assert!(s.apply_key(DeskKey::Char('e')).is_none());
        assert!(s.apply_key(DeskKey::Char('t')).is_none());
        assert_eq!(s.search_query, "set");
        assert_eq!(s.filtered_apps().len(), 1);
        assert!(s.apply_key(DeskKey::Backspace).is_none());
        assert_eq!(s.search_query, "se");
        assert!(s.apply_key(DeskKey::Char('t')).is_none());
        assert_eq!(s.search_query, "set");
    }

    #[test]
    fn apply_key_return_launches_first_match() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        let app = s.apply_key(DeskKey::Return).expect("a match exists");
        assert_eq!(app.name, "Settings");
        assert_eq!(app.exec, "dracsettings-gui");
        // No match: Return launches nothing.
        s.search_query = "zzz".to_string();
        assert!(s.apply_key(DeskKey::Return).is_none());
    }

    #[test]
    fn apply_key_escape_closes_and_clears() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        assert!(s.apply_key(DeskKey::Escape).is_none());
        assert!(!s.launcher_open);
        assert_eq!(s.search_query, "");
    }

    #[test]
    fn apply_key_workspace_only_when_closed() {
        let mut s = DeskState::fixture();
        assert!(!s.launcher_open);
        // Digits switch workspace when the launcher is closed.
        assert!(s.apply_key(DeskKey::Workspace(2)).is_none());
        assert_eq!(s.active_workspace, 2);
        // Out of range is rejected, never wrapped.
        assert!(s.apply_key(DeskKey::Workspace(4)).is_none());
        assert_eq!(s.active_workspace, 2);
        // Typing with no launcher open is dropped, not queued.
        assert!(s.apply_key(DeskKey::Char('x')).is_none());
        assert_eq!(s.search_query, "");
        assert!(s.apply_key(DeskKey::Return).is_none());
        // Digits go to the search field while the launcher is open.
        s.launcher_open = true;
        assert!(s.apply_key(DeskKey::Workspace(1)).is_none());
        assert_eq!(s.active_workspace, 2);
    }

    #[test]
    fn apply_key_f2_f3_toggle_and_switch_panels() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        // F2 opens notifications.
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        assert!(s.notif_open);
        assert!(!s.qs_open);
        // F2 again closes it.
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        assert!(!s.notif_open);
        // F3 opens quick settings.
        assert!(s.apply_key(DeskKey::QuickSettings).is_none());
        assert!(s.qs_open);
        assert!(!s.notif_open);
        // F2 switches: notifications open, quick settings closed.
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        assert!(s.notif_open);
        assert!(!s.qs_open);
        // F3 switches back.
        assert!(s.apply_key(DeskKey::QuickSettings).is_none());
        assert!(s.qs_open);
        assert!(!s.notif_open);
    }

    #[test]
    fn apply_key_escape_closes_side_panel_first() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        assert!(s.notif_open);
        // First Escape closes the panel only: launcher stays open
        // and the query survives.
        assert!(s.apply_key(DeskKey::Escape).is_none());
        assert!(!s.notif_open);
        assert!(s.launcher_open);
        assert_eq!(s.search_query, "set");
        // Second Escape closes the launcher and clears the query.
        assert!(s.apply_key(DeskKey::Escape).is_none());
        assert!(!s.launcher_open);
        assert_eq!(s.search_query, "");
    }

    #[test]
    fn apply_key_keys_dropped_while_side_panel_open() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        // Typing, Backspace and Return are dropped while the panel
        // is open — the launcher is behind it, so nothing may queue.
        assert!(s.apply_key(DeskKey::Char('x')).is_none());
        assert!(s.apply_key(DeskKey::Backspace).is_none());
        assert!(s.apply_key(DeskKey::Return).is_none());
        assert_eq!(s.search_query, "set");
        assert!(s.notif_open);
    }

    #[test]
    fn apply_key_side_keys_ignored_when_launcher_closed() {
        let mut s = DeskState::fixture();
        assert!(!s.launcher_open);
        assert!(s.apply_key(DeskKey::Notifications).is_none());
        assert!(s.apply_key(DeskKey::QuickSettings).is_none());
        assert!(!s.notif_open);
        assert!(!s.qs_open);
    }

    #[test]
    fn seed_fixtures_fills_centre_and_qs() {
        let mut s = DeskState::gather(&PathBuf::from("/nonexistent-apps-dir"));
        assert_eq!(s.notifications.count(), 0);
        s.seed_fixtures();
        assert_eq!(s.notifications.count(), 3);
        assert_eq!(s.qs.wifi_label(), "On");
        assert_eq!(s.qs.brightness, Some(80));
        // Apps + clock are untouched by the seeding.
        assert_eq!(s.apps.apps.len(), 0);
    }

    #[test]
    fn launcher_frame_never_paints_side_panel() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.notif_open = true;
        let frame = render_launcher(&s, &font);
        // The side-panel rect must stay bare desktop background in
        // the launcher frame — the panel owns its own surface.
        let bg = s.theme.palette.background.to_argb();
        assert_eq!(
            frame.pixel(SIDE_PANEL_X + SIDE_PANEL_W - 4, SIDE_PANEL_Y + 4),
            bg
        );
        assert_eq!(frame.pixel(SIDE_PANEL_X + 100, SIDE_PANEL_Y + 200), bg);
        // The launcher itself still renders (first tile present).
        let field = s.theme.palette.field.to_argb();
        assert_eq!(frame.pixel(GRID_X + 4, GRID_Y + 4), field);
    }

    #[test]
    fn split_exec_words_and_field_codes() {
        assert_eq!(
            split_exec("dracsettings-gui"),
            ("dracsettings-gui".to_string(), Vec::<String>::new())
        );
        assert_eq!(
            split_exec("dracedit --new-window %f"),
            ("dracedit".to_string(), vec!["--new-window".to_string()])
        );
        assert_eq!(
            split_exec("  spaced   out  %U  "),
            ("spaced".to_string(), vec!["out".to_string()])
        );
        assert_eq!(split_exec(""), (String::new(), Vec::<String>::new()));
    }

    #[test]
    fn launch_app_spawns_and_fails_honestly() {
        // /bin/true exits immediately; spawn must succeed.
        let app = AppEntry {
            name: "True".to_string(),
            exec: "/bin/true".to_string(),
            icon: None,
            source: PathBuf::from("/x/true.desktop"),
        };
        let mut child = launch_app(&app).expect("true spawns");
        let status = child.wait().expect("wait on true");
        assert!(status.success());
        // A missing program is an error, not a silent no-op.
        let missing = AppEntry {
            name: "Missing".to_string(),
            exec: "dracdesk-no-such-binary-xyz".to_string(),
            icon: None,
            source: PathBuf::from("/x/missing.desktop"),
        };
        assert!(launch_app(&missing).is_err());
    }

    #[test]
    fn notif_add_lists_newest_first() {
        let mut c = NotificationCentre::new();
        let a = c.add("App A", "First", "body one");
        let b = c.add("App B", "Second", "body two");
        assert_ne!(a, b);
        assert_eq!(c.count(), 2);
        let newest: Vec<&str> = c.list_newest().iter().map(|n| n.title.as_str()).collect();
        assert_eq!(newest, vec!["Second", "First"]);
    }

    #[test]
    fn notif_dismiss_removes_and_unknown_is_noop() {
        let mut c = NotificationCentre::new();
        let a = c.add("App", "One", "body");
        c.add("App", "Two", "body");
        assert!(c.dismiss(a));
        assert_eq!(c.count(), 1);
        assert_eq!(c.list_newest()[0].title, "Two");
        // Unknown id: no-op, false — never an error.
        assert!(!c.dismiss(9999));
        assert_eq!(c.count(), 1);
        c.clear();
        assert_eq!(c.count(), 0);
        assert!(c.list_newest().is_empty());
    }

    #[test]
    fn notif_cap_evicts_oldest() {
        let mut c = NotificationCentre::new();
        for i in 0..=NOTIF_CAP {
            c.add("App", &format!("N{i}"), "body");
        }
        assert_eq!(c.count(), NOTIF_CAP);
        // N0 (the oldest) was evicted; N1 is now the oldest kept.
        let oldest = c.items.first().unwrap();
        assert_eq!(oldest.title, "N1");
        let newest_list = c.list_newest();
        let newest = newest_list.first().unwrap();
        assert_eq!(newest.title, format!("N{NOTIF_CAP}"));
    }

    #[test]
    fn notif_age_text_bands() {
        let n = Notification {
            id: 1,
            app: "A".to_string(),
            title: "T".to_string(),
            body: "B".to_string(),
            received_at: 1000,
        };
        assert_eq!(n.age_text(1000), "just now");
        assert_eq!(n.age_text(1059), "just now");
        assert_eq!(n.age_text(1060), "1m ago");
        assert_eq!(n.age_text(1000 + 90), "1m ago");
        assert_eq!(n.age_text(1000 + 3600), "1h ago");
        assert_eq!(n.age_text(1000 + 86_400), "1d ago");
        // Future timestamp (clock skew) never goes negative.
        assert_eq!(n.age_text(500), "just now");
    }

    #[test]
    fn notif_store_round_trip() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let dir = std::env::temp_dir().join(format!(
            "dracdesk-notif-store-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notifications.log");
        // A missing store loads empty.
        let empty = NotificationCentre::load_from_store(&path);
        assert_eq!(empty.count(), 0);
        let mut c = NotificationCentre::new();
        c.add_at(
            "Software Centre",
            "Updates available",
            "3 updates ready.",
            1000,
        );
        c.add_at("Files", "USB\tplugged\nin", "body with\ttab", 2000);
        c.save_to_store(&path).expect("save must work");
        // Reload: same items, same ids, next id follows the max.
        let loaded = NotificationCentre::load_from_store(&path);
        assert_eq!(loaded.count(), 2);
        assert_eq!(loaded.items[0].title, "Updates available");
        assert_eq!(loaded.items[1].title, "USB\tplugged\nin");
        assert_eq!(loaded.items[1].body, "body with\ttab");
        let mut loaded = loaded;
        let next = loaded.add("Term", "Third", "b");
        assert_eq!(next, 3);
        // The store cap (100) is above the centre cap (20): a
        // store with 25 records loads only the newest 20.
        let mut big = NotificationCentre::new();
        for i in 0..25 {
            big.add_at("A", &format!("N{i}"), "b", i as u64);
        }
        big.save_to_store(&path).unwrap();
        let loaded = NotificationCentre::load_from_store(&path);
        assert_eq!(loaded.count(), NOTIF_CAP);
        assert_eq!(loaded.items[0].title, "N5");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_zone_from_env() {
        // ONE test owns the process-global env vars, so no other
        // test can race it.
        let zoneinfo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("dractime")
            .join("tests")
            .join("fixtures")
            .join("zoneinfo");
        std::env::set_var("DRACOS_ZONEINFO", zoneinfo.to_str().unwrap());
        std::env::set_var("DRACOS_TZ", "Asia/Karachi");
        let dir = std::env::temp_dir().join("dracdesk-test-apps-empty");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let state = DeskState::gather(&dir);
        assert_eq!(state.clock_zone, "Asia/Karachi");
        // The clock itself is the local HH:MM — Karachi is UTC+5,
        // so it differs from the UTC clock by exactly 5 hours.
        let utc = clock_utc_now();
        let (uh, um) = (
            utc[..2].parse::<i64>().unwrap(),
            utc[3..].parse::<i64>().unwrap(),
        );
        let (lh, lm) = (
            state.clock[..2].parse::<i64>().unwrap(),
            state.clock[3..].parse::<i64>().unwrap(),
        );
        let diff = (lh * 60 + lm - (uh * 60 + um)).rem_euclid(24 * 60);
        assert_eq!(diff, 5 * 60);
        std::env::remove_var("DRACOS_TZ");
        std::env::remove_var("DRACOS_ZONEINFO");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_wifi_no_device_is_unavailable() {
        let dir = std::env::temp_dir().join("dracdesk-test-net-empty");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            probe_wifi(&dir),
            QsState::Unavailable("No Wi-Fi device".to_string())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_wifi_reads_operstate() {
        let dir = std::env::temp_dir().join("dracdesk-test-net-wifi");
        let _ = fs::remove_dir_all(&dir);
        let wlan = dir.join("wlan0");
        fs::create_dir_all(wlan.join("wireless")).unwrap();
        fs::create_dir_all(dir.join("eth0")).unwrap();
        fs::write(wlan.join("operstate"), "up\n").unwrap();
        assert_eq!(probe_wifi(&dir), QsState::On);
        fs::write(wlan.join("operstate"), "down\n").unwrap();
        assert_eq!(probe_wifi(&dir), QsState::Off);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_brightness_present_and_absent() {
        let dir = std::env::temp_dir().join("dracdesk-test-backlight");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(probe_brightness(&dir), None);
        let dev = dir.join("intel_backlight");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("brightness"), "400\n").unwrap();
        fs::write(dev.join("max_brightness"), "1000\n").unwrap();
        assert_eq!(probe_brightness(&dir), Some(40));
        // A zero max is skipped, not a divide-by-zero.
        fs::write(dev.join("max_brightness"), "0\n").unwrap();
        assert_eq!(probe_brightness(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn qs_fixture_states() {
        let qs = QuickSettings::fixture();
        assert_eq!(qs.wifi, QsState::On);
        assert_eq!(
            qs.bluetooth,
            QsState::Unavailable("No Bluetooth backend yet".to_string())
        );
        assert_eq!(qs.brightness, Some(80));
        assert_eq!(qs.wifi_label(), "On");
    }

    #[test]
    fn truncate_str_caps_length() {
        assert_eq!(truncate_str("short", 10), "short");
        assert_eq!(truncate_str("abcdefghij", 10), "abcdefghij");
        let t = truncate_str("abcdefghijklmnop", 10);
        assert_eq!(t.chars().count(), 10);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn notif_frame_pixels() {
        let font = test_font();
        let s = DeskState::fixture();
        assert_eq!(s.notifications.count(), 3);
        let f = render_notifications(&s, &font);
        let p = &s.theme.palette;
        // Panel surface at a bare corner (below the header underline,
        // right of the header text, above the first row).
        assert_eq!(
            f.pixel(SIDE_PANEL_X + SIDE_PANEL_W - 4, SIDE_PANEL_Y + 4),
            p.surface.to_argb()
        );
        // Header text present.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                SIDE_PANEL_X + 16,
                SIDE_PANEL_Y + 8,
                SIDE_PANEL_X + 220,
                SIDE_PANEL_Y + 36
            ) > 0
        );
        // First (newest) notification title text present.
        let row0 = SIDE_PANEL_Y + NOTIF_HEADER_H + 8;
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                SIDE_PANEL_X + 16,
                row0 + 22,
                SIDE_PANEL_X + 300,
                row0 + 40
            ) > 0
        );
        // Footer "Clear all" text present.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                SIDE_PANEL_X + 16,
                SIDE_PANEL_Y + SIDE_PANEL_H - 30,
                SIDE_PANEL_X + 200,
                SIDE_PANEL_Y + SIDE_PANEL_H - 4
            ) > 0
        );
    }

    #[test]
    fn notif_empty_frame_shows_empty_state() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.notifications.clear();
        let f = render_notifications(&s, &font);
        let p = &s.theme.palette;
        // The empty-state line is drawn inside the panel.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                SIDE_PANEL_X + 16,
                SIDE_PANEL_Y + 60,
                SIDE_PANEL_X + 300,
                SIDE_PANEL_Y + 90
            ) > 0
        );
        // And the panel is otherwise bare surface at a row slot.
        assert_eq!(
            f.pixel(SIDE_PANEL_X + 100, SIDE_PANEL_Y + 200),
            p.surface.to_argb()
        );
    }

    #[test]
    fn qs_frame_pixels() {
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_quick_settings(&s, &font);
        let p = &s.theme.palette;
        // Panel surface at a bare corner.
        assert_eq!(
            f.pixel(SIDE_PANEL_X + SIDE_PANEL_W - 4, SIDE_PANEL_Y + 4),
            p.surface.to_argb()
        );
        // Header text present.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                SIDE_PANEL_X + 16,
                SIDE_PANEL_Y + 8,
                SIDE_PANEL_X + 220,
                SIDE_PANEL_Y + 36
            ) > 0
        );
        // Wi-Fi row (first row): On pill is the accent colour.
        // The pill is 28x28 at the row's right end; sample its corner.
        let row0 = SIDE_PANEL_Y + NOTIF_HEADER_H + 8;
        let px0 = SIDE_PANEL_X + SIDE_PANEL_W - 44;
        assert_eq!(f.pixel(px0 + 2, row0 + 16), p.accent.to_argb());
        // Bluetooth row (second row): Unavailable pill is field colour.
        let row1 = row0 + QS_ROW_H;
        assert_eq!(f.pixel(px0 + 2, row1 + 16), p.field.to_argb());
        // Brightness row: track at 90% across is still field colour
        // (level 80 fills the first 80%), fill at 25% is accent.
        let row2 = row1 + QS_ROW_H;
        let tx0 = SIDE_PANEL_X + 16;
        let tx1 = SIDE_PANEL_X + SIDE_PANEL_W - 80;
        assert_eq!(f.pixel(tx0 + 40, row2 + 48), p.accent.to_argb());
        assert_eq!(f.pixel(tx1 - 10, row2 + 48), p.field.to_argb());
    }

    #[test]
    fn panels_render_at_guest_size() {
        let font = test_font();
        let s = DeskState::fixture();
        let f1 = render_notifications(&s, &font);
        assert_eq!((f1.width, f1.height), (WIDTH, HEIGHT));
        let mut s2 = DeskState::fixture();
        s2.qs_open = true;
        let f2 = render_desktop_sized(&s2, &font, 1024, 768);
        assert_eq!((f2.width, f2.height), (1024, 768));
    }
}
