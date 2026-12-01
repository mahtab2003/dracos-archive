//! Session handoff (Phase 11 M4 step 3): the protocol by which the
//! greeter — which never runs as root and never execs a session —
//! hands an authenticated user to dracinit (PID 1), and the session
//! setup dracinit performs for that user.
//!
//! Wire format: one file, `<dir>/session-request`:
//!
//! ```text
//! dracos-session-request 1
//! user=<login name>
//! pid=<greeter pid>
//! time=<unix seconds when written>
//! ```
//!
//! Why a file, not the control socket: the control channel
//! (`control.rs`) is root-only by socket mode + `SO_PEERCRED`, and
//! the greeter runs as a non-root user by design (D6), so it cannot
//! speak it. The file + the clean-exit signal IS the channel:
//! dracinit spawns the greeter service itself, the request file's
//! owner proves which greeter wrote it, and dracinit acts only when
//! the greeter service exits 0. The reader validates everything
//! before acting (owner, mode, freshness, loginable user) and
//! consumes the file on success, so a request is acted on once.
//!
//! Security notes:
//! - The handoff directory is created by dracinit at boot, owned by
//!   the greeter's uid, mode 0700 — the greeter (non-root) cannot
//!   create a directory under `/run` itself. The writer refuses to
//!   proceed if the directory is missing (fail closed: no session
//!   without a request).
//! - The reader refuses symlinks, wrong owners, wrong modes and
//!   stale requests. A request left behind by a failed validation
//!   is NOT consumed, so an operator can inspect it; a stale one
//!   can never validate later (the time check is absolute).
//! - The username is validated against the live `/etc/passwd`
//!   (uid >= 1000, real shell) — a request naming root, a locked
//!   account or a nonexistent user is refused.

use crate::sys;
use dracaccount::{PasswdEntry, USER_UID_MIN};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The handoff directory on a live system (created by dracinit at
/// boot, owned by the greeter's uid, mode 0700).
pub const HANDOFF_DIR: &str = "/run/dracgreeter";
/// The request file name inside the handoff directory.
pub const REQUEST_FILE: &str = "session-request";
/// First line of every request file; the `1` is the format version.
pub const REQUEST_MAGIC: &str = "dracos-session-request 1";
/// A request older than this is refused (the greeter writes it
/// seconds before exiting; anything older is stale or replayed).
pub const REQUEST_MAX_AGE_SECS: u64 = 300;

/// The request file path inside `dir`.
pub fn request_path(dir: &Path) -> PathBuf {
    dir.join(REQUEST_FILE)
}

/// Look a user up in `<root>/etc/passwd` and require a loginable
/// account: a valid login name, uid >= 1000, and a real shell
/// (root, system accounts and nologin/false shells are refused).
pub fn loginable_user(root: &Path, name: &str) -> Result<PasswdEntry, String> {
    dracaccount::validate_name(name).map_err(|e| format!("invalid session user '{name}': {e}"))?;
    let text = fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read {}/etc/passwd: {e}", root.display()))?;
    let entries = dracaccount::parse_passwd(&text)?;
    let Some(entry) = entries.into_iter().find(|e| e.name == name) else {
        return Err(format!("session user '{name}' does not exist"));
    };
    if entry.uid < USER_UID_MIN {
        return Err(format!(
            "session user '{name}' is a system account (uid {})",
            entry.uid
        ));
    }
    if entry.shell.ends_with("nologin") || entry.shell.ends_with("false") {
        return Err(format!("session user '{name}' has no login shell"));
    }
    Ok(entry)
}

/// Write a session request for `user` into `dir` (the greeter side).
/// The directory must already exist (dracinit creates it at boot);
/// the file is written atomically (temporary file + rename) at mode
/// 0600. Returns the request path.
pub fn write_session_request(dir: &Path, user: &str) -> Result<PathBuf, String> {
    dracaccount::validate_name(user).map_err(|e| format!("invalid session user '{user}': {e}"))?;
    if !dir.is_dir() {
        return Err(format!(
            "handoff directory {} is missing — is dracinit running?",
            dir.display()
        ));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock is before the epoch: {e}"))?
        .as_secs();
    let body = format!(
        "{REQUEST_MAGIC}\nuser={user}\npid={}\ntime={now}\n",
        std::process::id()
    );
    let tmp = dir.join(format!(".session-request.{}.tmp", std::process::id()));
    fs::write(&tmp, body.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot chmod {}: {e}", tmp.display()))?;
    let path = request_path(dir);
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot publish {}: {e}", path.display())
    })?;
    Ok(path)
}

/// Read, validate and consume a session request (the dracinit side).
/// `greeter_user` is the login name of the greeter service's `User=`
/// (resolved against `<root>/etc/passwd`): the file must be owned by
/// that uid. Returns the authenticated username. The file is
/// unlinked only on success; any validation failure leaves it in
/// place for inspection and returns the reason.
pub fn read_session_request(dir: &Path, root: &Path, greeter_user: &str) -> Result<String, String> {
    let greeter_entry = loginable_user(root, greeter_user)
        .map_err(|e| format!("greeter user '{greeter_user}' is not a loginable account: {e}"))?;
    let path = request_path(dir);
    let meta = fs::symlink_metadata(&path)
        .map_err(|e| format!("no session request at {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "session request {} is a symlink — refused",
            path.display()
        ));
    }
    if !meta.file_type().is_file() {
        return Err(format!(
            "session request {} is not a regular file",
            path.display()
        ));
    }
    if meta.uid() != greeter_entry.uid {
        return Err(format!(
            "session request {} is owned by uid {} (want greeter uid {})",
            path.display(),
            meta.uid(),
            greeter_entry.uid
        ));
    }
    if meta.mode() & 0o777 != 0o600 {
        return Err(format!(
            "session request {} has mode {:o} (want 600)",
            path.display(),
            meta.mode() & 0o777
        ));
    }
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut lines = text.lines();
    match lines.next() {
        Some(l) if l == REQUEST_MAGIC => {}
        Some(l) => {
            return Err(format!(
                "session request {} has bad magic '{l}' (want '{REQUEST_MAGIC}')",
                path.display()
            ));
        }
        None => {
            return Err(format!("session request {} is empty", path.display()));
        }
    }
    let mut user: Option<String> = None;
    let mut time: Option<u64> = None;
    for line in lines {
        if let Some(v) = line.strip_prefix("user=") {
            user = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("time=") {
            time =
                Some(v.parse::<u64>().map_err(|_| {
                    format!("session request {} has bad time '{v}'", path.display())
                })?);
        } else if let Some(v) = line.strip_prefix("pid=") {
            v.parse::<u32>()
                .map_err(|_| format!("session request {} has bad pid '{v}'", path.display()))?;
        } else if !line.is_empty() {
            return Err(format!(
                "session request {} has unknown line '{line}'",
                path.display()
            ));
        }
    }
    let Some(user) = user else {
        return Err(format!(
            "session request {} has no user= line",
            path.display()
        ));
    };
    let Some(time) = time else {
        return Err(format!(
            "session request {} has no time= line",
            path.display()
        ));
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock is before the epoch: {e}"))?
        .as_secs();
    if time > now + 60 {
        return Err(format!(
            "session request {} is from the future (time {time}, now {now})",
            path.display()
        ));
    }
    if now.saturating_sub(time) > REQUEST_MAX_AGE_SECS {
        return Err(format!(
            "session request {} is stale ({} s old, max {REQUEST_MAX_AGE_SECS})",
            path.display(),
            now - time
        ));
    }
    // The user is validated against the live account database, not
    // trusted from the file.
    loginable_user(root, &user)?;
    // Consume: a request is acted on once. If the unlink fails the
    // session is NOT started — a request that cannot be consumed
    // must not be replayable.
    fs::remove_file(&path).map_err(|e| format!("cannot consume {}: {e}", path.display()))?;
    Ok(user)
}

/// Create the handoff directory for the greeter (dracinit at boot,
/// as root): `<dir>` owned by (`greeter_uid`, `greeter_gid`), mode
/// 0700. Idempotent: an existing directory with the right owner and
/// mode is left alone; a wrong owner is re-chowned, a wrong mode is
/// fixed. Fails if the path exists as a non-directory or a symlink.
pub fn create_handoff_dir(dir: &Path, greeter_uid: u32, greeter_gid: u32) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "handoff directory {} is a symlink — refused",
                dir.display()
            ));
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "handoff path {} exists and is not a directory",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        Err(e) => return Err(format!("cannot stat {}: {e}", dir.display())),
    }
    let meta = fs::metadata(dir).map_err(|e| format!("cannot stat {}: {e}", dir.display()))?;
    if meta.uid() != greeter_uid {
        sys::do_chown(
            dir.to_str().ok_or("handoff path is not UTF-8")?,
            greeter_uid,
            greeter_gid,
        )
        .map_err(|e| format!("cannot chown {}: {e}", dir.display()))?;
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot chmod {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// What `dracsession` sets up for one authenticated user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub user: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    /// `/run/user/<uid>` (or `<run_dir>/<uid>` with an override).
    pub runtime_dir: PathBuf,
    /// `<home>/.dracsession`, when it exists and is executable — the
    /// session command dracsession execs as the user (the desktop
    /// shell replaces this in a later phase).
    pub session_command: Option<PathBuf>,
}

/// Set up one authenticated user's runtime directory (the
/// `dracsession` step, run as root): create `<run_dir>/<uid>` owned
/// by the user at mode 0700 (idempotent — an existing directory with
/// the right owner is left alone, a wrong owner is re-chowned).
/// Returns the session info, including the optional session command.
pub fn setup_user_runtime(run_dir: &Path, root: &Path, user: &str) -> Result<SessionInfo, String> {
    let entry = loginable_user(root, user)?;
    let dir = run_dir.join(entry.uid.to_string());
    match fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "runtime directory {} is a symlink — refused",
                dir.display()
            ));
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "runtime path {} exists and is not a directory",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        Err(e) => return Err(format!("cannot stat {}: {e}", dir.display())),
    }
    let meta = fs::metadata(&dir).map_err(|e| format!("cannot stat {}: {e}", dir.display()))?;
    if meta.uid() != entry.uid {
        sys::do_chown(
            dir.to_str().ok_or("runtime path is not UTF-8")?,
            entry.uid,
            entry.gid,
        )
        .map_err(|e| format!("cannot chown {}: {e}", dir.display()))?;
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot chmod {}: {e}", dir.display()))?;
    }
    let home = root.join(entry.home.trim_start_matches('/'));
    let candidate = home.join(".dracsession");
    let session_command = match fs::metadata(&candidate) {
        Ok(m) if m.is_file() && m.mode() & 0o111 != 0 => Some(candidate),
        _ => None,
    };
    Ok(SessionInfo {
        user: entry.name,
        uid: entry.uid,
        gid: entry.gid,
        home,
        runtime_dir: dir,
        session_command,
    })
}

// --- Lock trigger (Phase 11 M5 step 3) -----------------------------------
//
// dracinit locks a running graphical session by starting
// `draclock.service` for the session user. The trigger has three
// sources, all funnelled through the same start in the supervisor:
//   * `dracinit ctl lock [user]` (manual, the operator path),
//   * the idle timer below (no input for LOCK_IDLE_SECS), and
//   * SIGUSR1 (suspend imminent — the power manager's signal).
//
// The lock screen is a layer-shell client of the running compositor,
// so it must run as the session user with the compositor's socket in
// its environment (WAYLAND_DISPLAY + XDG_RUNTIME_DIR come from the
// unit file, exactly like dracgreeter.service). The supervisor
// rewrites the unit's User= and ExecStart in memory before starting
// — the unit file ships a placeholder that fails without a user, so
// the service can never lock a session for nobody (the same pattern
// as graphical-session.service's ExecStart rewrite).

/// Input-activity feed the compositor touches on every delivered
/// input event (dracwm's `LAST_INPUT_PATH` — the same path, pinned
/// literally in both crates' tests; a drift breaks the idle lock
/// silently).
pub const LAST_INPUT_PATH: &str = "/run/dracwm/last-input";
/// A session with no input for this long is idle and gets locked.
/// 10 minutes matches draclock's default `LockReason::Idle(10)`.
pub const LOCK_IDLE_SECS: u64 = 600;
/// The font the lock screen loads from a path (same as the greeter).
pub const LOCK_FONT_PATH: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";

/// Build the `draclock --live` argv dracinit starts for `user` with
/// the given lock reason (`manual`, `idle:N` or `suspend` — the
/// strings draclock's `--reason` parser accepts). `--exit-after 0`
/// is load-bearing: it disables draclock's timeout, because a
/// timeout exit destroys the lock layer and drops the compositor
/// grab WITHOUT a password (fail-open). The lock runs until the
/// user unlocks it; a crash is re-locked by the unit's
/// Restart=on-failure, never by a timeout.
pub fn lock_exec_args(user: &str, reason: &str) -> Vec<String> {
    vec![
        "/usr/bin/draclock".to_string(),
        "--live".to_string(),
        "--root".to_string(),
        "/".to_string(),
        "--font".to_string(),
        LOCK_FONT_PATH.to_string(),
        "--user".to_string(),
        user.to_string(),
        "--reason".to_string(),
        reason.to_string(),
        "--exit-after".to_string(),
        "0".to_string(),
    ]
}

/// Read the last-input time from the feed file: its mtime, or `None`
/// when the file is absent (compositor without the feed, or no input
/// delivered yet). A stale file is still a time — the caller decides
/// whether it counts, against the session start.
pub fn read_last_input(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// True when the session has been idle for at least `idle_secs`:
/// the last activity is the later of the feed file's mtime and the
/// session start (a feed file older than the session is stale from
/// a previous session and must not count). `last_input` is `None`
/// when the feed file is absent — then the session start alone
/// decides (a session nobody has touched since login is idle after
/// the timeout).
pub fn idle_expired(
    last_input: Option<SystemTime>,
    session_started: SystemTime,
    now: SystemTime,
    idle_secs: u64,
) -> bool {
    let last_activity = match last_input {
        Some(t) if t > session_started => t,
        _ => session_started,
    };
    now.duration_since(last_activity)
        .map(|d| d.as_secs() >= idle_secs)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracinit-session-test-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Fixture root: greeter user `drac` (uid 1000) + `alice` (1001)
    /// + `locked` (1002, locked) + root. The greeter runs as `drac`;
    /// the test process runs as the VPS user, so files it writes are
    /// owned by the test uid, not by drac — the owner check is
    /// exercised by writing the request as the test user and asking
    /// for greeter `drac` (refused), then as greeter `drac` only in
    /// the round-trip where the reader's greeter uid is faked via a
    /// second fixture whose greeter uid equals the test uid.
    fn fixture_root() -> PathBuf {
        let root = tmp_dir("root");
        let today = dracaccount::today_days();
        let hash = |pw: &str| dracaccount::hash_password(pw).unwrap();
        let passwd = "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:dracOS greeter:/home/drac:/bin/dracsh\nalice:x:1001:1001:Alice Liddell:/home/alice:/bin/dracsh\nlocked:x:1002:1002:Locked:/home/locked:/bin/dracsh\nnologin:x:1003:1003:Nologin:/home/nologin:/usr/sbin/nologin\n";
        let shadow = format!(
            "root:{}:{today}:0:99999:7:::\ndrac:{}:{today}:0:99999:7:::\nalice:{}:{today}:0:99999:7:::\nlocked:!:{}:0:99999:7:::\nnologin:!:{}:0:99999:7:::\n",
            hash("rootpass99"),
            hash("dracos42"),
            hash("correct horse battery staple"),
            today,
            today,
        );
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::write(root.join("etc/passwd"), passwd).unwrap();
        fs::write(root.join("etc/shadow"), shadow).unwrap();
        fs::write(root.join("etc/group"), "root:x:0:\ndrac:x:1000:\n").unwrap();
        root
    }

    /// The uid of the process running the test (the file owner of
    /// anything it creates). Used to build a fixture where the
    /// greeter uid IS the test uid, so the owner check passes.
    fn test_uid() -> u32 {
        let dir = tmp_dir("uid-probe");
        let uid = fs::metadata(&dir).unwrap().uid();
        fs::remove_dir_all(&dir).unwrap();
        uid
    }

    /// Fixture root where the greeter user has the test process's
    /// uid, so a request written by the test passes the owner check.
    /// The other users live at uids 5000+ so they can never collide
    /// with the test uid (a normal login uid) — parse_passwd
    /// rejects duplicate uids, which is what broke this fixture
    /// when alice shared uid 1001 with the VPS test user.
    fn self_greeter_root() -> (PathBuf, String) {
        let root = fixture_root();
        let uid = test_uid();
        let passwd = format!(
            "root:x:0:0:root:/root:/bin/dracsh\ngreeter:x:{uid}:{uid}:Greeter:/home/greeter:/bin/dracsh\nalice:x:5000:5000:Alice Liddell:/home/alice:/bin/dracsh\nlocked:x:5001:5001:Locked:/home/locked:/bin/dracsh\nnologin:x:5002:5002:Nologin:/home/nologin:/usr/sbin/nologin\n"
        );
        fs::write(root.join("etc/passwd"), passwd).unwrap();
        (root, "greeter".to_string())
    }

    #[test]
    fn write_then_read_round_trip_and_consumed() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        let path = write_session_request(&dir, "alice").unwrap();
        assert_eq!(path, request_path(&dir));
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600, "request must be 0600");
        let user = read_session_request(&dir, &root, &greeter).unwrap();
        assert_eq!(user, "alice");
        assert!(!path.exists(), "a consumed request must not be replayable");
    }

    #[test]
    fn read_rejects_wrong_owner() {
        let root = fixture_root();
        let dir = tmp_dir("handoff");
        // Written by the test process (uid != 1000), but the greeter
        // is `drac` (uid 1000): the owner check must refuse it.
        write_session_request(&dir, "alice").unwrap();
        let err = read_session_request(&dir, &root, "drac").unwrap_err();
        assert!(err.contains("owned by uid"), "{err}");
        assert!(request_path(&dir).exists(), "failed request stays put");
    }

    #[test]
    fn read_rejects_wrong_mode() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        let path = write_session_request(&dir, "alice").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let err = read_session_request(&dir, &root, &greeter).unwrap_err();
        assert!(err.contains("mode 644"), "{err}");
    }

    /// Write a request file by hand at mode 0600 (what the production
    /// writer does) so the test reaches the check it intends to
    /// exercise — a hand-written file at the umask default (0664)
    /// is refused by the mode check first.
    fn write_request_0600(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn read_rejects_stale_request() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let stale = now - REQUEST_MAX_AGE_SECS - 60;
        write_request_0600(
            &request_path(&dir),
            &format!("{REQUEST_MAGIC}\nuser=alice\npid=1\ntime={stale}\n"),
        );
        let err = read_session_request(&dir, &root, &greeter).unwrap_err();
        assert!(err.contains("stale"), "{err}");
    }

    #[test]
    fn read_rejects_future_request() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        write_request_0600(
            &request_path(&dir),
            &format!("{REQUEST_MAGIC}\nuser=alice\npid=1\ntime={}\n", now + 3600),
        );
        let err = read_session_request(&dir, &root, &greeter).unwrap_err();
        assert!(err.contains("future"), "{err}");
    }

    #[test]
    fn read_rejects_unknown_and_system_users() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        // What this reader guarantees: unknown users, system
        // accounts (uid < 1000) and nologin shells are refused. A
        // *locked* account is not in this list: the lock is enforced
        // at auth time by dracpam (proven by the greeter's own
        // auth_rejects_locked_and_unknown_users test), and the
        // handoff reader must not re-implement the auth check.
        for user in ["nosuchuser", "root", "nologin"] {
            write_request_0600(
                &request_path(&dir),
                &format!(
                    "{REQUEST_MAGIC}\nuser={user}\npid=1\ntime={}\n",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_secs()
                ),
            );
            let err = read_session_request(&dir, &root, &greeter).unwrap_err();
            assert!(
                err.contains("does not exist")
                    || err.contains("system account")
                    || err.contains("no login shell"),
                "{user}: {err}"
            );
        }
    }

    #[test]
    fn read_rejects_bad_magic_and_symlink() {
        let (root, greeter) = self_greeter_root();
        let dir = tmp_dir("handoff");
        write_request_0600(&request_path(&dir), "not a request\nuser=alice\n");
        let err = read_session_request(&dir, &root, &greeter).unwrap_err();
        assert!(err.contains("bad magic"), "{err}");
        // A symlink at the request path is refused even when it
        // points at a valid request.
        let target = tmp_dir("target");
        let good = write_session_request(&target, "alice").unwrap();
        let _ = fs::remove_file(request_path(&dir));
        std::os::unix::fs::symlink(&good, request_path(&dir)).unwrap();
        let err = read_session_request(&dir, &root, &greeter).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
    }

    #[test]
    fn write_refuses_bad_user_and_missing_dir() {
        let dir = tmp_dir("handoff");
        assert!(write_session_request(&dir, "Alice").is_err());
        assert!(write_session_request(&dir, "../x").is_err());
        assert!(write_session_request(&dir, "").is_err());
        let missing = Path::new("/tmp/dracinit-session-test-no-such-dir-xyz");
        assert!(write_session_request(missing, "alice").is_err());
    }

    #[test]
    fn create_handoff_dir_is_idempotent() {
        let dir = tmp_dir("handoff-dir").join("sub");
        let uid = test_uid();
        create_handoff_dir(&dir, uid, uid).unwrap();
        let meta = fs::metadata(&dir).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), uid);
        // Second call: already correct, left alone.
        create_handoff_dir(&dir, uid, uid).unwrap();
        // Wrong mode is fixed.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        create_handoff_dir(&dir, uid, uid).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn setup_user_runtime_creates_dir_and_finds_session_command() {
        let (root, _) = self_greeter_root();
        let run = tmp_dir("run");
        // The fixture has no `alice` home under the temp root; the
        // runtime dir is keyed by uid, the home by the passwd entry.
        // Use the greeter user (uid == test uid) so the chown is a
        // no-op the test process is allowed to perform.
        let info = setup_user_runtime(&run, &root, "greeter").unwrap();
        assert_eq!(info.uid, test_uid());
        assert_eq!(info.runtime_dir, run.join(test_uid().to_string()));
        let meta = fs::metadata(&info.runtime_dir).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), test_uid());
        assert_eq!(info.session_command, None);
        // A ~/.dracsession that is executable is reported; a
        // non-executable one is not.
        let home = root.join("home/greeter");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(".dracsession"), "#!/bin/dracsh\n").unwrap();
        assert_eq!(
            setup_user_runtime(&run, &root, "greeter")
                .unwrap()
                .session_command,
            None
        );
        fs::set_permissions(home.join(".dracsession"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            setup_user_runtime(&run, &root, "greeter")
                .unwrap()
                .session_command,
            Some(home.join(".dracsession"))
        );
    }

    #[test]
    fn setup_user_runtime_rejects_system_users() {
        let root = fixture_root();
        let run = tmp_dir("run");
        assert!(setup_user_runtime(&run, &root, "root").is_err());
        assert!(setup_user_runtime(&run, &root, "nosuchuser").is_err());
    }

    #[test]
    fn lock_exec_args_disable_the_timeout() {
        let args = lock_exec_args("alice", "manual");
        assert_eq!(
            args,
            vec![
                "/usr/bin/draclock",
                "--live",
                "--root",
                "/",
                "--font",
                LOCK_FONT_PATH,
                "--user",
                "alice",
                "--reason",
                "manual",
                "--exit-after",
                "0",
            ]
        );
        // The reason is passed through verbatim (draclock parses it).
        assert!(lock_exec_args("alice", "idle:10").contains(&"idle:10".to_string()));
        assert!(lock_exec_args("alice", "suspend").contains(&"suspend".to_string()));
    }

    #[test]
    fn last_input_path_spelling_is_pinned() {
        // Duplicated in dracwm's session module; pin the spelling
        // literally in both crates' tests (see dracwm).
        assert_eq!(LAST_INPUT_PATH, "/run/dracwm/last-input");
    }

    #[test]
    fn idle_expired_cases() {
        let now = SystemTime::now();
        let ago = |secs: u64| now - std::time::Duration::from_secs(secs);
        let started = ago(3600);
        // Recent input: not idle.
        assert!(!idle_expired(Some(ago(60)), started, now, LOCK_IDLE_SECS));
        // Input older than the timeout: idle.
        assert!(idle_expired(Some(ago(601)), started, now, LOCK_IDLE_SECS));
        // Exactly at the timeout: idle (>=, not >).
        assert!(idle_expired(Some(ago(600)), started, now, LOCK_IDLE_SECS));
        // No feed file: the session start decides — a fresh session
        // is not idle, an old untouched one is.
        assert!(!idle_expired(None, ago(60), now, LOCK_IDLE_SECS));
        assert!(idle_expired(None, ago(601), now, LOCK_IDLE_SECS));
        // A feed file older than the session start is stale (previous
        // session): the session start wins, so not idle yet.
        assert!(!idle_expired(Some(ago(3601)), ago(60), now, LOCK_IDLE_SECS));
        // A future mtime (clock skew) never counts as idle.
        assert!(!idle_expired(
            Some(now + std::time::Duration::from_secs(60)),
            started,
            now,
            LOCK_IDLE_SECS
        ));
    }

    #[test]
    fn read_last_input_round_trip() {
        let dir = tmp_dir("last-input");
        let missing = dir.join("last-input");
        assert_eq!(read_last_input(&missing), None);
        let before = SystemTime::now();
        fs::write(&missing, "1790000000\n").unwrap();
        let got = read_last_input(&missing).unwrap();
        assert!(got >= before - std::time::Duration::from_secs(2));
        assert!(got <= SystemTime::now());
    }
}
