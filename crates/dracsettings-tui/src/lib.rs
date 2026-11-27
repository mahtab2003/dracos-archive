//! `dracsettings-tui` library: the settings model behind the
//! settings front-end — hostname, timezone, users/groups, service
//! units and keychain status. All filesystem work is rooted at a
//! caller-supplied `root` ("/" on a live system, a fixture tree
//! under test), so it is unit-testable without a terminal and
//! without touching the host; the binary in `src/bin/` owns only
//! the TUI.
//!
//! Design (Phase 8 M7, decision 11): every change writes through
//! the owning library and is audited through the draclog audit
//! facility. Password changes go through the dracpam `passwd`
//! service, never by writing shadow directly. Service enable /
//! disable edits the unit's `[Install] WantedBy`, the same
//! mechanism dracinit already honours at boot. Runtime start /
//! stop goes through dracinit's control channel
//! (`dracinit::control`, `/run/dracinit.sock`) — the TUI speaks
//! the same line protocol as `dracinit ctl`, and reports PID 1's
//! reply verbatim.
//!
//! Audit path: `draclog::audit::audit_log_path()` —
//! `/var/log/dracaudit.log` by default, `DRAC_AUDIT_LOG` overrides
//! it (the e2e points it at the fixture tree). A mutation whose
//! audit write fails reports the failure in its error string:
//! the change itself already happened, and the caller must show
//! that honestly instead of claiming success.

use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// True when the caller runs as uid 0.
pub fn is_root() -> bool {
    unsafe { getuid() == 0 }
}

extern "C" {
    fn getuid() -> u32;
    fn sethostname(name: *const std::os::raw::c_char, len: usize) -> std::os::raw::c_int;
}

/// Username of the user running this process, resolved against
/// the REAL `/etc/passwd` — never against the account database
/// being edited (`root`), which under test is a fixture tree
/// whose uids have nothing to do with the operator. (A fixture
/// user allocated the runner's uid used to be mistaken for the
/// operator, so removing it was wrongly refused. Same scan as
/// `dracsh::user_for_uid`; stdlib-only, read-only.)
fn current_username() -> Option<String> {
    let me = unsafe { getuid() };
    let text = fs::read_to_string("/etc/passwd").ok()?;
    for line in text.lines() {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _ = fields.next();
        if fields.next().and_then(|s| s.parse::<u32>().ok()) == Some(me) {
            return Some(name.to_string());
        }
    }
    None
}

/// The audit actor for settings changes (draclog's own resolution:
/// the user owning the current uid, or `uid:<n>`).
fn audit(actor_event: &str, subject: &str, detail: &str) -> Result<(), String> {
    let actor = draclog::audit::current_actor();
    draclog::audit::append_audit(
        &draclog::audit::audit_log_path(),
        &actor,
        actor_event,
        subject,
        "ok",
        detail,
    )
    .map(|_| ())
}

/// A mutation that applied but whose audit record failed to land.
/// The caller must show this text verbatim: the change happened,
/// the audit did not.
fn audit_failed(action: &str, e: String) -> String {
    format!("{action} applied, but the audit record failed: {e}")
}

// ---------------------------------------------------------------- hostname

/// Read the hostname from `<root>/etc/hostname` (first line,
/// trimmed). Missing file reads as empty — the caller shows
/// "(unset)".
pub fn hostname(root: &Path) -> Result<String, String> {
    let path = root.join("etc/hostname");
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text.lines().next().unwrap_or("").trim().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// RFC 1034/1123 shape: 1–63 characters, letters, digits and
/// hyphens, never leading or trailing with a hyphen.
pub fn validate_hostname(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 63 {
        return Err("hostname must be 1-63 characters".to_string());
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("hostname must not start or end with '-'".to_string());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("hostname may only contain letters, digits and '-'".to_string());
    }
    Ok(())
}

/// Write `<root>/etc/hostname` and, when `live` is true, apply it
/// to the running kernel with `sethostname(2)`. Unit tests pass
/// `live = false` so the host's hostname is never touched; the
/// TUI passes `live = true`.
pub fn set_hostname(root: &Path, name: &str, live: bool) -> Result<(), String> {
    validate_hostname(name)?;
    let path = root.join("etc/hostname");
    fs::write(&path, format!("{name}\n"))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    if let Ok(md) = fs::metadata(&path) {
        let mut perms = md.permissions();
        perms.set_mode(0o644);
        let _ = fs::set_permissions(&path, perms);
    }
    if live {
        let cname = CString::new(name).map_err(|_| "hostname contains NUL".to_string())?;
        let rc = unsafe { sethostname(cname.as_ptr(), cname.as_bytes().len()) };
        if rc != 0 {
            return Err(format!(
                "hostname file written, but sethostname failed: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    audit("settings.hostname", name, "hostname set").map_err(|e| audit_failed("hostname change", e))
}

// ---------------------------------------------------------------- timezone

/// Zones offered when no zoneinfo data is installed (or the scan
/// finds almost nothing): the zones a dracOS user most plausibly
/// needs, plus UTC. Kept sorted.
pub const COMMON_ZONES: &[&str] = &[
    "Africa/Cairo",
    "America/Chicago",
    "America/Los_Angeles",
    "America/New_York",
    "America/Toronto",
    "Asia/Dubai",
    "Asia/Karachi",
    "Asia/Kolkata",
    "Asia/Singapore",
    "Asia/Tokyo",
    "Australia/Sydney",
    "Etc/UTC",
    "Europe/Berlin",
    "Europe/London",
    "Europe/Paris",
    "Pacific/Auckland",
    "UTC",
];

/// A zone name is safe to use as a path under zoneinfo: relative,
/// no `..`, only letters, digits and `_-+/.` separators.
pub fn validate_zone_name(zone: &str) -> Result<(), String> {
    if zone.is_empty() || zone.starts_with('/') || zone.contains("..") {
        return Err(format!("'{zone}' is not a valid zone name"));
    }
    if !zone
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/'))
    {
        return Err(format!("'{zone}' is not a valid zone name"));
    }
    Ok(())
}

/// Read the current timezone: `<root>/etc/timezone` first, else the
/// `/usr/share/zoneinfo/` prefix stripped from the
/// `<root>/etc/localtime` symlink target. Empty when neither exists.
pub fn timezone(root: &Path) -> Result<String, String> {
    let tz_path = root.join("etc/timezone");
    if let Ok(text) = fs::read_to_string(&tz_path) {
        let zone = text.lines().next().unwrap_or("").trim().to_string();
        if !zone.is_empty() {
            return Ok(zone);
        }
    }
    let link = root.join("etc/localtime");
    if let Ok(target) = fs::read_link(&link) {
        let t = target.to_string_lossy().into_owned();
        if let Some(rest) = t.strip_prefix("/usr/share/zoneinfo/") {
            return Ok(rest.to_string());
        }
        return Ok(t);
    }
    Ok(String::new())
}

fn scan_zoneinfo(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for item in entries.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        // Zone data files never contain a dot; the dotted entries
        // are tables (zone.tab), leap-second files and the posix/
        // right/ subtrees, none of which is a selectable zone.
        if name.contains('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = item.path();
        let md = match item.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if md.is_dir() {
            scan_zoneinfo(&path, &rel, out);
        } else if md.is_file() {
            out.insert(rel);
        }
    }
}

/// Zones the user may pick: every zone file under
/// `<root>/usr/share/zoneinfo`, falling back to [`COMMON_ZONES`]
/// (merged in) when the scan finds almost nothing — a bare dracOS
/// image ships no tzdata, and the setting must still be choosable
/// (it is recorded in /etc/timezone even when the zoneinfo file
/// is absent; `set_timezone` reports that).
pub fn list_timezones(root: &Path) -> Vec<String> {
    let mut zones = BTreeSet::new();
    scan_zoneinfo(&root.join("usr/share/zoneinfo"), "", &mut zones);
    if zones.len() < 5 {
        for z in COMMON_ZONES {
            zones.insert(z.to_string());
        }
    }
    zones.into_iter().collect()
}

/// Outcome of setting the timezone: whether the zoneinfo data
/// file actually exists under the root.
pub struct SetTimezoneOutcome {
    pub zoneinfo_present: bool,
}

/// Write `<root>/etc/timezone` and point `<root>/etc/localtime`
/// at `/usr/share/zoneinfo/<zone>`. The zone must be a known
/// zone (from [`list_timezones`]) or a well-formed name; an
/// absent zoneinfo file is reported, not hidden.
pub fn set_timezone(root: &Path, zone: &str) -> Result<SetTimezoneOutcome, String> {
    validate_zone_name(zone)?;
    let known = list_timezones(root);
    if !known.iter().any(|z| z == zone) {
        return Err(format!(
            "'{zone}' is not a known timezone (see list_timezones)"
        ));
    }
    let tz_path = root.join("etc/timezone");
    fs::write(&tz_path, format!("{zone}\n"))
        .map_err(|e| format!("cannot write {}: {e}", tz_path.display()))?;
    let link = root.join("etc/localtime");
    let target = format!("/usr/share/zoneinfo/{zone}");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&target, &link)
        .map_err(|e| format!("cannot link {}: {e}", link.display()))?;
    let present = root.join("usr/share/zoneinfo").join(zone).is_file();
    audit("settings.timezone", zone, "timezone set")
        .map_err(|e| audit_failed("timezone change", e))?;
    Ok(SetTimezoneOutcome {
        zoneinfo_present: present,
    })
}

// ---------------------------------------------------------------- users

/// One row of the Users view.
#[derive(Debug, Clone)]
pub struct UserRow {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
    /// Locked (`!`/`*` hash), passwordless (empty hash) or set.
    pub password_state: PasswordState,
}

/// Password state as the Users view shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordState {
    Locked,
    Passwordless,
    Set,
}

impl PasswordState {
    pub fn label(self) -> &'static str {
        match self {
            PasswordState::Locked => "locked",
            PasswordState::Passwordless => "no password",
            PasswordState::Set => "set",
        }
    }
}

/// All users, sorted by uid. `root` is the account-database root.
pub fn list_users(root: &Path) -> Result<Vec<UserRow>, String> {
    let db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    let mut rows: Vec<UserRow> = db
        .passwd
        .iter()
        .map(|p| {
            let state = match db.find_shadow(&p.name) {
                Some(s) if dracaccount::is_locked(&s.hash) => PasswordState::Locked,
                Some(s) if s.hash.is_empty() => PasswordState::Passwordless,
                _ => PasswordState::Set,
            };
            UserRow {
                name: p.name.clone(),
                uid: p.uid,
                gid: p.gid,
                gecos: p.gecos.clone(),
                home: p.home.clone(),
                shell: p.shell.clone(),
                password_state: state,
            }
        })
        .collect();
    rows.sort_by_key(|r| r.uid);
    Ok(rows)
}

/// One row of the Groups view.
#[derive(Debug, Clone)]
pub struct GroupRow {
    pub name: String,
    pub gid: u32,
    pub members: Vec<String>,
}

pub fn list_groups(root: &Path) -> Result<Vec<GroupRow>, String> {
    let db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    let mut rows: Vec<GroupRow> = db
        .group
        .iter()
        .map(|g| GroupRow {
            name: g.name.clone(),
            gid: g.gid,
            members: g.members.clone(),
        })
        .collect();
    rows.sort_by_key(|r| r.gid);
    Ok(rows)
}

/// Add a user: locked account, private group, home
/// `/home/<name>`, shell `/bin/dracsh`. The home directory itself
/// is NOT created (the owner creates it, or the account stays
/// login-less until a password is set with `p`).
pub fn add_user(root: &Path, name: &str) -> Result<(), String> {
    let mut db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    db.add_user(&dracaccount::NewUser {
        name: name.to_string(),
        uid: None,
        gid: None,
        gecos: String::new(),
        home: format!("/home/{name}"),
        shell: "/bin/dracsh".to_string(),
        system: false,
        hash: "!".to_string(),
    })?;
    db.save()
        .map_err(|e| format!("cannot save account database: {e}"))?;
    audit("settings.user.add", name, "user added (locked)").map_err(|e| audit_failed("user add", e))
}

/// Remove a user. Refuses `root` and the user running this
/// process (a settings UI must not delete its own operator).
/// The home directory is left on disk (like `userdel` without
/// `-r`); the returned path is the home that was left behind.
pub fn remove_user(root: &Path, name: &str) -> Result<PathBuf, String> {
    if name == "root" {
        return Err("cannot remove 'root'".to_string());
    }
    // The operator is whoever runs this process on the host —
    // resolved against the real /etc/passwd, not the database
    // being edited (in production they are the same file, so
    // behaviour there is unchanged).
    if current_username().as_deref() == Some(name) {
        return Err(format!("cannot remove the current user '{name}'"));
    }
    let mut db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    let removed = db.remove_user(name)?;
    db.save()
        .map_err(|e| format!("cannot save account database: {e}"))?;
    audit("settings.user.remove", name, "user removed")
        .map_err(|e| audit_failed("user remove", e))?;
    Ok(removed.home)
}

/// Change a user's password through the dracpam `passwd` service
/// (never by writing shadow directly). The TUI runs as root, so
/// no current password is required (`old = None`); a non-root
/// caller must supply the current password.
pub fn change_password(
    root: &Path,
    user: &str,
    old: Option<&str>,
    new: &str,
) -> Result<(), String> {
    dracaccount::check_password_policy(new, user)?;
    let pam = dracpam::Pam::open(root).map_err(|e| format!("cannot open PAM config: {e}"))?;
    pam.change_password("passwd", user, old, new)?;
    audit("settings.user.passwd", user, "password changed")
        .map_err(|e| audit_failed("password change", e))
}

/// Add a group (regular group, next free gid).
pub fn add_group(root: &Path, name: &str) -> Result<(), String> {
    let mut db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    db.add_group(&dracaccount::NewGroup {
        name: name.to_string(),
        gid: None,
        system: false,
    })?;
    db.save()
        .map_err(|e| format!("cannot save account database: {e}"))?;
    audit("settings.group.add", name, "group added").map_err(|e| audit_failed("group add", e))
}

/// Remove a group. The owning library refuses a group that is
/// any user's primary group; that refusal is surfaced verbatim.
pub fn remove_group(root: &Path, name: &str) -> Result<(), String> {
    let mut db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    db.remove_group(name)?;
    db.save()
        .map_err(|e| format!("cannot save account database: {e}"))?;
    audit("settings.group.remove", name, "group removed")
        .map_err(|e| audit_failed("group remove", e))
}

// ---------------------------------------------------------------- services

/// One row of the Services view.
#[derive(Debug, Clone)]
pub struct UnitRow {
    pub name: String,
    pub description: String,
    /// `WantedBy` is non-empty (enabled for the next boot).
    pub enabled: bool,
    /// A process whose argv[0] matches the unit's ExecStart is
    /// alive right now (read from /proc, not from dracinit).
    pub running: bool,
    pub restart: String,
}

/// The directory holding dracinit unit files.
pub fn units_dir(root: &Path) -> PathBuf {
    root.join("etc/dracinit/services")
}

fn proc_running(exec_start: &[String]) -> bool {
    let Some(prog) = exec_start.first() else {
        return false;
    };
    let base = prog.rsplit('/').next().unwrap_or(prog.as_str());
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.bytes().next().map_or(true, |b| !b.is_ascii_digit()) {
            continue;
        }
        let cmdline = match fs::read(entry.path().join("cmdline")) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let argv0 = cmdline.split(|b| *b == 0).next().unwrap_or(&[]);
        let argv0 = String::from_utf8_lossy(argv0).into_owned();
        if argv0.is_empty() {
            continue;
        }
        if argv0 == *prog || argv0.rsplit('/').next().unwrap_or("") == base {
            return true;
        }
    }
    false
}

/// All `.service` units under `<root>/etc/dracinit/services`,
/// sorted by name. A unit that fails to parse is reported as a
/// row with the error as its description — a broken unit file
/// must be visible, not silently skipped.
pub fn list_units(root: &Path) -> Result<Vec<UnitRow>, String> {
    let dir = units_dir(root);
    let mut names: Vec<String> = Vec::new();
    match fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".service") {
                    names.push(name);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot list {}: {e}", dir.display())),
    }
    names.sort();
    let mut rows = Vec::new();
    for name in names {
        let path = dir.join(&name);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                rows.push(UnitRow {
                    name,
                    description: format!("unreadable: {e}"),
                    enabled: false,
                    running: false,
                    restart: String::new(),
                });
                continue;
            }
        };
        match dracinit::unit::parse_unit(&name, &text) {
            Ok((unit, _warnings)) => {
                let (running, restart) = match &unit.service {
                    Some(s) => (
                        proc_running(&s.exec_start),
                        format!("{:?}", s.restart).to_lowercase(),
                    ),
                    None => (false, String::new()),
                };
                rows.push(UnitRow {
                    name,
                    description: unit.description.clone(),
                    enabled: !unit.wanted_by.is_empty(),
                    running,
                    restart,
                });
            }
            Err(e) => rows.push(UnitRow {
                name,
                description: format!("parse error: {e}"),
                enabled: false,
                running: false,
                restart: String::new(),
            }),
        }
    }
    Ok(rows)
}

/// Enable or disable a unit for the next boot by editing its
/// `[Install] WantedBy`: enabled means
/// `WantedBy=multi-user.target`; disabled removes every WantedBy
/// line from `[Install]`. Other sections and keys are preserved
/// byte-for-byte. Returns the unit's new enabled state.
pub fn set_unit_enabled(root: &Path, name: &str, enabled: bool) -> Result<bool, String> {
    if !name.ends_with(".service") || name.contains('/') || name.contains("..") {
        return Err(format!("'{name}' is not a unit name"));
    }
    let path = units_dir(root).join(name);
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut out: Vec<String> = Vec::new();
    let mut in_install = false;
    let mut saw_install = false;
    let mut saw_wanted = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_install = trimmed == "[Install]";
            if in_install {
                saw_install = true;
            }
            out.push(line.to_string());
            continue;
        }
        if in_install && trimmed.starts_with("WantedBy=") {
            saw_wanted = true;
            if enabled {
                // Keep exactly one WantedBy line, normalised.
                if !out.iter().any(|l| l.trim() == "WantedBy=multi-user.target") {
                    out.push("WantedBy=multi-user.target".to_string());
                }
            }
            // Disabled: drop the line entirely.
            continue;
        }
        out.push(line.to_string());
    }
    if enabled && !saw_wanted {
        if !saw_install {
            out.push(String::new());
            out.push("[Install]".to_string());
        }
        out.push("WantedBy=multi-user.target".to_string());
    }
    let mut new_text = out.join("\n");
    new_text.push('\n');
    fs::write(&path, &new_text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    audit(
        "settings.service.enable",
        name,
        if enabled {
            "service enabled"
        } else {
            "service disabled"
        },
    )
    .map_err(|e| audit_failed("service enable change", e))?;
    Ok(enabled)
}

/// Start a service right now, through dracinit's control
/// channel (`/run/dracinit.sock`) — the same protocol `dracinit
/// ctl` speaks. Returns PID 1's reply text (e.g. "started (pid
/// 123)"). A missing socket reports that PID 1 is not listening;
/// the running state in the Services view is refreshed by the
/// caller afterwards. The request is audited only on success —
/// a refused start is PID 1's answer, not a change.
pub fn service_start(name: &str) -> Result<String, String> {
    let reply =
        dracinit::control::send_command(&dracinit::control::Command::Start(name.to_string()))?;
    audit("settings.service.start", name, &reply.text)
        .map_err(|e| audit_failed("service start", e))?;
    Ok(reply.text)
}

/// Stop a service right now, through dracinit's control channel.
/// Same shape as [`service_start`].
pub fn service_stop(name: &str) -> Result<String, String> {
    let reply =
        dracinit::control::send_command(&dracinit::control::Command::Stop(name.to_string()))?;
    audit("settings.service.stop", name, &reply.text)
        .map_err(|e| audit_failed("service stop", e))?;
    Ok(reply.text)
}

// ---------------------------------------------------------------- keychain

/// One row of the Keychain view: a user and their vault state.
/// The view only reports — unlock is `drackey`'s job.
#[derive(Debug, Clone)]
pub struct KeyRow {
    pub name: String,
    pub uid: u32,
    pub vault: VaultState,
}

/// Vault state as the Keychain view shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultState {
    /// No vault file for this user.
    None,
    /// Vault exists, no live session key (locked).
    Locked,
    /// Vault exists and a session key file is present (unlocked).
    Unlocked,
    /// The vault could not be read (error text is the row hint).
    Error,
}

impl VaultState {
    pub fn label(self) -> &'static str {
        match self {
            VaultState::None => "no vault",
            VaultState::Locked => "locked",
            VaultState::Unlocked => "unlocked",
            VaultState::Error => "read error",
        }
    }
}

pub fn keychain_status(root: &Path) -> Result<Vec<KeyRow>, String> {
    let users = list_users(root)?;
    let mut rows = Vec::new();
    for u in users {
        let user = match drackey::resolve_user(root, &u.name) {
            Ok(u) => u,
            Err(_) => {
                rows.push(KeyRow {
                    name: u.name,
                    uid: u.uid,
                    vault: VaultState::Error,
                });
                continue;
            }
        };
        // The vault lookup is rooted: the fixture's passwd lists
        // real homes (/root, /home/drac), and the unrooted read
        // would report host state (EACCES under /root as non-root
        // reads as "error", not "no vault").
        let vault = match drackey::read_vault_at(&drackey::vault_path_under(root, &user)) {
            Ok(Some(_)) => {
                if drackey::read_key_file(root, u.uid).is_some() {
                    VaultState::Unlocked
                } else {
                    VaultState::Locked
                }
            }
            Ok(None) => VaultState::None,
            Err(_) => VaultState::Error,
        };
        rows.push(KeyRow {
            name: u.name,
            uid: u.uid,
            vault,
        });
    }
    Ok(rows)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs as tfs;

    /// Fixture root: etc/{hostname,timezone,passwd,shadow,group,
    /// dracinit/services/}, var/log, usr/share/zoneinfo (two zones).
    /// DRAC_AUDIT_LOG points at the fixture so no host file is
    /// touched; DRAC_ACCOUNT_ROOT is unset (AccountDb takes the
    /// root parameter; dracpam reads <root>/etc/dracpam.conf).
    /// The returned guard holds the audit-env lock for the whole
    /// test: DRAC_AUDIT_LOG is process-global, and parallel tests
    /// would otherwise point each other's audit writes at the
    /// wrong fixture.
    fn fixture() -> (PathBuf, PathBuf, std::sync::MutexGuard<'static, ()>) {
        use std::sync::Mutex;
        static AUDIT_ENV_LOCK: Mutex<()> = Mutex::new(());
        let guard = AUDIT_ENV_LOCK.lock().unwrap();
        let root = tempfile_root();
        let etc = root.join("etc");
        tfs::create_dir_all(etc.join("dracinit/services")).unwrap();
        tfs::create_dir_all(root.join("var/log")).unwrap();
        tfs::create_dir_all(root.join("usr/share/zoneinfo/Asia")).unwrap();
        tfs::create_dir_all(root.join("usr/share/zoneinfo/Europe")).unwrap();
        tfs::write(etc.join("hostname"), "drac-test\n").unwrap();
        tfs::write(etc.join("timezone"), "Asia/Karachi\n").unwrap();
        tfs::write(
            root.join("usr/share/zoneinfo/Asia/Karachi"),
            b"TZif-fixture",
        )
        .unwrap();
        tfs::write(
            root.join("usr/share/zoneinfo/Europe/London"),
            b"TZif-fixture",
        )
        .unwrap();
        tfs::write(
            etc.join("passwd"),
            "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:drac:/home/drac:/bin/dracsh\n",
        )
        .unwrap();
        tfs::write(
            etc.join("shadow"),
            "root:$6$rounds=1$salt$hash:20000:0:99999:7:::\ndrac:!:20000:0:99999:7:::\n",
        )
        .unwrap();
        tfs::write(
            etc.join("group"),
            "root:x:0:\nwheel:x:1000:drac\ndrac:x:1001:\n",
        )
        .unwrap();
        tfs::write(
            etc.join("dracinit/services/dracdod.service"),
            "[Unit]\nDescription=dracdo daemon\n\n[Service]\nExecStart=/usr/bin/dracdod\nRestart=always\n\n[Install]\nWantedBy=multi-user.target\n",
        )
        .unwrap();
        tfs::write(
            etc.join("dracinit/services/idle.service"),
            "[Unit]\nDescription=Idle thing\n\n[Service]\nExecStart=/usr/bin/idle-thing\n",
        )
        .unwrap();
        // Audit into the fixture: the library reads
        // DRAC_AUDIT_LOG via draclog::audit::audit_log_path().
        std::env::set_var("DRAC_AUDIT_LOG", root.join("var/log/dracaudit.log"));
        (root.clone(), root, guard)
    }

    /// A unique temp dir per test (parallel-safe): pid + a
    /// per-process counter under /tmp.
    fn tempfile_root() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("dracsettings-test-{}-{n}", std::process::id()));
        tfs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hostname_roundtrip_and_validation() {
        let (_keep, root, _guard) = fixture();
        assert_eq!(hostname(&root).unwrap(), "drac-test");
        assert!(validate_hostname("ok-host-1").is_ok());
        assert!(validate_hostname("").is_err());
        assert!(validate_hostname("-bad").is_err());
        assert!(validate_hostname("bad-").is_err());
        assert!(validate_hostname("bad_name").is_err());
        assert!(validate_hostname(&"x".repeat(64)).is_err());
        // live=false: the file changes, the host hostname does not.
        set_hostname(&root, "new-host", false).unwrap();
        assert_eq!(hostname(&root).unwrap(), "new-host");
        assert_eq!(
            tfs::read_to_string(root.join("etc/hostname")).unwrap(),
            "new-host\n"
        );
        assert!(set_hostname(&root, "bad_name", false).is_err());
        // The audit record landed in the fixture log.
        let log = tfs::read_to_string(root.join("var/log/dracaudit.log")).unwrap();
        assert!(log.contains("settings.hostname"));
    }

    #[test]
    fn timezone_list_and_set() {
        let (_keep, root, _guard) = fixture();
        assert_eq!(timezone(&root).unwrap(), "Asia/Karachi");
        let zones = list_timezones(&root);
        assert!(zones.contains(&"Asia/Karachi".to_string()));
        assert!(zones.contains(&"Europe/London".to_string()));
        // COMMON_ZONES is merged in when the scan is thin.
        assert!(zones.contains(&"UTC".to_string()));
        let out = set_timezone(&root, "Europe/London").unwrap();
        assert!(out.zoneinfo_present);
        assert_eq!(timezone(&root).unwrap(), "Europe/London");
        assert_eq!(
            tfs::read_to_string(root.join("etc/timezone")).unwrap(),
            "Europe/London\n"
        );
        assert_eq!(
            tfs::read_link(root.join("etc/localtime"))
                .unwrap()
                .to_string_lossy(),
            "/usr/share/zoneinfo/Europe/London"
        );
        // A known zone with no zoneinfo file reports honestly.
        let out = set_timezone(&root, "Asia/Kolkata").unwrap();
        assert!(!out.zoneinfo_present);
        assert_eq!(timezone(&root).unwrap(), "Asia/Kolkata");
        assert!(set_timezone(&root, "No/Such").is_err());
        assert!(set_timezone(&root, "../etc/passwd").is_err());
        assert!(set_timezone(&root, "/etc/passwd").is_err());
    }

    #[test]
    fn users_add_remove_and_groups() {
        let (_keep, root, _guard) = fixture();
        let users = list_users(&root).unwrap();
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].name, "root");
        assert_eq!(users[1].password_state, PasswordState::Locked);
        add_user(&root, "alice").unwrap();
        let users = list_users(&root).unwrap();
        let alice = users.iter().find(|u| u.name == "alice").unwrap();
        assert_eq!(alice.home, "/home/alice");
        assert_eq!(alice.shell, "/bin/dracsh");
        assert_eq!(alice.password_state, PasswordState::Locked);
        // Duplicate add is refused by the owning library.
        assert!(add_user(&root, "alice").is_err());
        // Groups: alice's private group appeared; add + remove one.
        let groups = list_groups(&root).unwrap();
        assert!(groups.iter().any(|g| g.name == "alice"));
        add_group(&root, "devs").unwrap();
        assert!(list_groups(&root).unwrap().iter().any(|g| g.name == "devs"));
        remove_group(&root, "devs").unwrap();
        assert!(!list_groups(&root).unwrap().iter().any(|g| g.name == "devs"));
        // Primary group of a user cannot be removed.
        assert!(remove_group(&root, "alice").is_err());
        // Removing root and the current user is refused. The
        // current user is whoever runs this process (resolved
        // against the real /etc/passwd, not the fixture): root
        // on this dev VM, ubuntu on the VPS — either way never
        // the fixture user alice, so removing alice must succeed
        // on any runner. (Before this fix the guard read the
        // runner's uid out of the FIXTURE passwd, and on the VPS
        // alice was allocated uid 1001 — the runner's own uid —
        // so her removal was wrongly refused.)
        assert!(remove_user(&root, "root").is_err());
        // The guard itself, exercised for real when the operator
        // is not root: add the operator as a fixture user and
        // confirm removal is refused as "the current user".
        // (As root the operator IS root, already covered above.)
        let mut expected_users = 2;
        if let Some(me) = current_username() {
            if me != "root" {
                add_user(&root, &me).unwrap();
                let err = remove_user(&root, &me).unwrap_err();
                assert!(err.contains("cannot remove the current user"), "{err}");
                expected_users += 1;
            }
        }
        let home = remove_user(&root, "alice").unwrap();
        assert_eq!(home, PathBuf::from("/home/alice"));
        assert_eq!(list_users(&root).unwrap().len(), expected_users);
    }

    #[test]
    fn units_list_enable_disable() {
        let (_keep, root, _guard) = fixture();
        let units = list_units(&root).unwrap();
        assert_eq!(units.len(), 2);
        let dod = units.iter().find(|u| u.name == "dracdod.service").unwrap();
        assert!(dod.enabled);
        assert_eq!(dod.description, "dracdo daemon");
        let idle = units.iter().find(|u| u.name == "idle.service").unwrap();
        assert!(!idle.enabled);
        // Disable: the WantedBy line goes, the rest survives.
        assert!(!set_unit_enabled(&root, "dracdod.service", false).unwrap());
        let text = tfs::read_to_string(root.join("etc/dracinit/services/dracdod.service")).unwrap();
        assert!(!text.contains("WantedBy"));
        assert!(text.contains("ExecStart=/usr/bin/dracdod"));
        assert!(
            !list_units(&root)
                .unwrap()
                .iter()
                .find(|u| u.name == "dracdod.service")
                .unwrap()
                .enabled
        );
        // Re-enable: one WantedBy line, under [Install].
        assert!(set_unit_enabled(&root, "dracdod.service", true).unwrap());
        let text = tfs::read_to_string(root.join("etc/dracinit/services/dracdod.service")).unwrap();
        assert_eq!(text.matches("WantedBy=multi-user.target").count(), 1);
        // Enabling a unit with no [Install] section adds one.
        assert!(set_unit_enabled(&root, "idle.service", true).unwrap());
        let text = tfs::read_to_string(root.join("etc/dracinit/services/idle.service")).unwrap();
        assert!(text.contains("[Install]\nWantedBy=multi-user.target"));
        assert!(set_unit_enabled(&root, "nope.service", true).is_err());
        assert!(set_unit_enabled(&root, "../x.service", true).is_err());
    }

    #[test]
    fn keychain_status_reports() {
        let (_keep, root, _guard) = fixture();
        let rows = keychain_status(&root).unwrap();
        assert_eq!(rows.len(), 2);
        // No vault files exist in the fixture.
        assert!(rows.iter().all(|r| r.vault == VaultState::None));
        // A vault under the FIXTURE root is reported (locked: no
        // session key under the fixture run dir) — and the root
        // row stays None: the lookup is rooted, so a vault in the
        // real /root never leaks into a fixture's rows.
        let vault = root.join("home/drac/.drackey/vault");
        tfs::create_dir_all(vault.parent().unwrap()).unwrap();
        tfs::write(&vault, b"fixture-vault").unwrap();
        let rows = keychain_status(&root).unwrap();
        let drac = rows.iter().find(|r| r.name == "drac").unwrap();
        assert_eq!(drac.vault, VaultState::Locked);
        let root_row = rows.iter().find(|r| r.name == "root").unwrap();
        assert_eq!(root_row.vault, VaultState::None);
    }
}
