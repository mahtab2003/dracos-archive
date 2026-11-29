//! `dracaccount` — the dracOS account database (Phase 7 M1).
//!
//! One parser, one truth for `/etc/passwd`, `/etc/shadow` and
//! `/etc/group`: strict parsing (a malformed line is an error, never
//! silently skipped), order-preserving rendering, locked atomic writes
//! (flock + write-temp + fsync + rename + fsync-dir), uid/gid
//! allocation, name validation, and password hashing/verification via
//! glibc `crypt(3)` (`$6$` SHA-512).
//!
//! `dracinit::passwd` (Phase 2) is deleted; `draclogin` and `dracinit`
//! depend on this crate instead. Account tools (`useradd`, `passwd`,
//! …) in drac-coreutils are thin wrappers over [`AccountDb`].

pub mod sys;

pub use sys::{crypt_password, read_password_tty, zeroize_string};

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Minimum password length enforced by [`check_password_policy`]
/// (M2's dracpam password facility calls the same helper).
pub const MIN_PASSWORD_LEN: usize = 8;

/// System uid/gid range (100–999); regular users start at 1000.
pub const SYSTEM_UID_MAX: u32 = 999;
pub const USER_UID_MIN: u32 = 1000;
pub const USER_UID_MAX: u32 = 59999;

/// One `/etc/passwd` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswdEntry {
    pub name: String,
    /// Password placeholder (`x` = see shadow; empty = no password).
    pub passwd: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
}

/// One `/etc/shadow` entry — all nine fields are kept (Phase 2 kept
/// only the hash; aging needs the rest for `passwd -S`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowEntry {
    pub name: String,
    /// Full hash (`$6$...`) or `!`/`*` (locked) or empty (passwordless).
    pub hash: String,
    pub lastchg: Option<u64>,
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub warn: Option<u64>,
    pub inactive: Option<u64>,
    pub expire: Option<u64>,
    pub flag: String,
}

/// One `/etc/group` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEntry {
    pub name: String,
    /// Group password (`x` = see gshadow; empty = none). Preserved
    /// verbatim; dracOS does not use group passwords.
    pub passwd: String,
    pub gid: u32,
    pub members: Vec<String>,
}

// ---------------------------------------------------------------- parse

/// Parse `/etc/passwd` text, preserving file order. Strict: wrong field
/// count, bad uid/gid, duplicate name, or duplicate uid is an error.
pub fn parse_passwd(text: &str) -> Result<Vec<PasswdEntry>, String> {
    let mut out = Vec::new();
    let mut names = HashSet::new();
    let mut uids = HashSet::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() != 7 {
            return Err(format!(
                "/etc/passwd:{}: expected 7 fields, got {}: {line}",
                lineno + 1,
                f.len()
            ));
        }
        let uid: u32 = f[2]
            .parse()
            .map_err(|_| format!("/etc/passwd:{}: bad uid '{}'", lineno + 1, f[2]))?;
        let gid: u32 = f[3]
            .parse()
            .map_err(|_| format!("/etc/passwd:{}: bad gid '{}'", lineno + 1, f[3]))?;
        if !names.insert(f[0].to_string()) {
            return Err(format!(
                "/etc/passwd:{}: duplicate user '{}'",
                lineno + 1,
                f[0]
            ));
        }
        if !uids.insert(uid) {
            return Err(format!("/etc/passwd:{}: duplicate uid {uid}", lineno + 1));
        }
        out.push(PasswdEntry {
            name: f[0].to_string(),
            passwd: f[1].to_string(),
            uid,
            gid,
            gecos: f[4].to_string(),
            home: f[5].to_string(),
            shell: f[6].to_string(),
        });
    }
    Ok(out)
}

/// Parse `/etc/shadow` text, preserving file order. Strict: exactly 9
/// fields, duplicate names rejected. Numeric fields must be empty or
/// a valid `u64` (a negative or garbage value is an error, never
/// silently treated as "no limit").
pub fn parse_shadow(text: &str) -> Result<Vec<ShadowEntry>, String> {
    let mut out = Vec::new();
    let mut names = HashSet::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() != 9 {
            return Err(format!(
                "/etc/shadow:{}: expected 9 fields, got {}: {line}",
                lineno + 1,
                f.len()
            ));
        }
        let num = |i: usize, what: &str| -> Result<Option<u64>, String> {
            if f[i].is_empty() {
                Ok(None)
            } else {
                f[i].parse::<u64>()
                    .map(Some)
                    .map_err(|_| format!("/etc/shadow:{}: bad {what} '{}'", lineno + 1, f[i]))
            }
        };
        if !names.insert(f[0].to_string()) {
            return Err(format!(
                "/etc/shadow:{}: duplicate user '{}'",
                lineno + 1,
                f[0]
            ));
        }
        out.push(ShadowEntry {
            name: f[0].to_string(),
            hash: f[1].to_string(),
            lastchg: num(2, "lastchg")?,
            min: num(3, "min")?,
            max: num(4, "max")?,
            warn: num(5, "warn")?,
            inactive: num(6, "inactive")?,
            expire: num(7, "expire")?,
            flag: f[8].to_string(),
        });
    }
    Ok(out)
}

/// Parse `/etc/group` text, preserving file order. Strict: exactly 4
/// fields, duplicate names or gids rejected.
pub fn parse_group(text: &str) -> Result<Vec<GroupEntry>, String> {
    let mut out = Vec::new();
    let mut names = HashSet::new();
    let mut gids = HashSet::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() != 4 {
            return Err(format!(
                "/etc/group:{}: expected 4 fields, got {}: {line}",
                lineno + 1,
                f.len()
            ));
        }
        let gid: u32 = f[2]
            .parse()
            .map_err(|_| format!("/etc/group:{}: bad gid '{}'", lineno + 1, f[2]))?;
        if !names.insert(f[0].to_string()) {
            return Err(format!(
                "/etc/group:{}: duplicate group '{}'",
                lineno + 1,
                f[0]
            ));
        }
        if !gids.insert(gid) {
            return Err(format!("/etc/group:{}: duplicate gid {gid}", lineno + 1));
        }
        let members: Vec<String> = if f[3].is_empty() {
            Vec::new()
        } else {
            f[3].split(',').map(str::to_string).collect()
        };
        out.push(GroupEntry {
            name: f[0].to_string(),
            passwd: f[1].to_string(),
            gid,
            members,
        });
    }
    Ok(out)
}

// --------------------------------------------------------------- render

fn opt(n: Option<u64>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

/// Render passwd entries exactly as they are stored (one line each,
/// trailing newline).
pub fn render_passwd(entries: &[PasswdEntry]) -> String {
    let mut s = String::new();
    for e in entries {
        s.push_str(&format!(
            "{}:{}:{}:{}:{}:{}:{}\n",
            e.name, e.passwd, e.uid, e.gid, e.gecos, e.home, e.shell
        ));
    }
    s
}

/// Render shadow entries exactly as they are stored.
pub fn render_shadow(entries: &[ShadowEntry]) -> String {
    let mut s = String::new();
    for e in entries {
        s.push_str(&format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}\n",
            e.name,
            e.hash,
            opt(e.lastchg),
            opt(e.min),
            opt(e.max),
            opt(e.warn),
            opt(e.inactive),
            opt(e.expire),
            e.flag
        ));
    }
    s
}

/// Render group entries exactly as they are stored.
pub fn render_group(entries: &[GroupEntry]) -> String {
    let mut s = String::new();
    for e in entries {
        s.push_str(&format!(
            "{}:{}:{}:{}\n",
            e.name,
            e.passwd,
            e.gid,
            e.members.join(",")
        ));
    }
    s
}

/// Supplementary group ids for `user` (groups listing the user as a
/// member), sorted, excluding the primary gid (the caller adds that
/// separately).
pub fn supplementary_gids(groups: &[GroupEntry], user: &str) -> Vec<u32> {
    let mut gids: Vec<u32> = groups
        .iter()
        .filter(|g| g.members.iter().any(|m| m == user))
        .map(|g| g.gid)
        .collect();
    gids.sort_unstable();
    gids.dedup();
    gids
}

// ----------------------------------------------------------- validation

/// Validate a user/group name: `^[a-z_][a-z0-9_-]{0,31}$`, and not
/// `root` when creating a *new* account (only the system owns root).
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty name".to_string());
    }
    if name.len() > 32 {
        return Err(format!("name '{name}' is longer than 32 characters"));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_lowercase() || first == '_') {
        return Err(format!(
            "name '{name}' must start with a lowercase letter or '_'"
        ));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
        return Err(format!(
            "name '{name}' may only contain lowercase letters, digits, '_' and '-'"
        ));
    }
    if name.contains(':') || name.contains('\n') {
        return Err(format!("name '{name}' contains a forbidden character"));
    }
    Ok(())
}

/// Minimal password policy (M1; M2's dracpam password facility calls
/// this same helper so there is exactly one policy): non-empty, at
/// least [`MIN_PASSWORD_LEN`] characters, not equal to the username.
/// Password *history* is not in v1 (design-doc debt).
pub fn check_password_policy(password: &str, username: &str) -> Result<(), String> {
    check_password_policy_len(password, username, MIN_PASSWORD_LEN)
}

/// Password policy with an explicit minimum length. `dracpam` reads
/// `minlen=` from `/etc/dracpam.conf` and calls this; the default is
/// [`MIN_PASSWORD_LEN`]. The rules are the same as
/// [`check_password_policy`]: non-empty, at least `min_len`
/// characters, not equal to the username.
pub fn check_password_policy_len(
    password: &str,
    username: &str,
    min_len: usize,
) -> Result<(), String> {
    if password.is_empty() {
        return Err("empty password not allowed".to_string());
    }
    if password.chars().count() < min_len {
        return Err(format!("password must be at least {min_len} characters"));
    }
    if password == username {
        return Err("password must not be the username".to_string());
    }
    Ok(())
}

// --------------------------------------------------------------- crypto

/// Constant-time string comparison (no early exit on mismatch).
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..ab.len() {
        diff |= ab[i] ^ bb[i];
    }
    diff == 0
}

/// A shadow hash is locked when it is `!`, `*`, or starts with `!`
/// (locked hash, e.g. `!$6$...`).
pub fn is_locked(hash: &str) -> bool {
    hash == "!" || hash == "*" || hash.starts_with('!')
}

/// Hash `password` with a fresh random `$6$` (SHA-512 crypt) salt.
/// The returned string is the full shadow hash field.
pub fn hash_password(password: &str) -> io::Result<String> {
    let salt = make_salt()?;
    sys::crypt_password(password, &salt)
}

/// Verify `password` against a shadow `hash`. Locked (`!`/`*`) and
/// empty hashes never verify (an empty hash means "passwordless" —
/// the caller authenticates that case without a password, as
/// `draclogin` does). Returns `Ok(false)` on mismatch, `Err` only
/// when `crypt(3)` itself fails.
pub fn verify_password(password: &str, hash: &str) -> io::Result<bool> {
    if hash.is_empty() || is_locked(hash) || !hash.starts_with('$') {
        return Ok(false);
    }
    let computed = sys::crypt_password(password, hash)?;
    Ok(constant_time_eq(&computed, hash))
}

/// Build a `$6$<16 chars>$` salt from `/dev/urandom`.
fn make_salt() -> io::Result<String> {
    const ALPHABET: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let bytes = sys::random_bytes(12)?;
    let mut salt = String::from("$6$");
    for b in &bytes {
        salt.push(ALPHABET[(b & 63) as usize] as char);
    }
    // 12 bytes give 12 chars; top up with 4 more from the same bytes.
    for b in bytes.iter().take(4) {
        salt.push(ALPHABET[(b.wrapping_add(17) & 63) as usize] as char);
    }
    salt.push('$');
    Ok(salt)
}

/// Days since the Unix epoch (for shadow `lastchg`).
pub fn today_days() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86400)
        .unwrap_or(0)
}

// ------------------------------------------------------------ AccountDb

/// Specification for a new user (see [`AccountDb::add_user`]).
#[derive(Debug, Clone)]
pub struct NewUser {
    pub name: String,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub gecos: String,
    pub home: String,
    pub shell: String,
    /// System account (uid 100–999, no home unless the caller makes one).
    pub system: bool,
    /// Initial shadow hash: `!` (locked, the default), `` (passwordless),
    /// or a full `$6$...` hash.
    pub hash: String,
}

/// Specification for a new group (see [`AccountDb::add_group`]).
#[derive(Debug, Clone)]
pub struct NewGroup {
    pub name: String,
    pub gid: Option<u32>,
    pub system: bool,
}

/// What [`AccountDb::remove_user`] removed, so the caller (the applet)
/// can remove the home directory and the private group afterwards.
#[derive(Debug, Clone)]
pub struct RemovedUser {
    pub home: PathBuf,
    /// The user's private group (same name, gid == user's gid, no
    /// other members) was removed from the group database.
    pub private_group_removed: bool,
}

/// The account database under a root (normally `/`, or a test root).
/// Holds the `/etc/.pwd.lock` flock for its whole lifetime: load,
/// mutate, and save under one lock, so two tools can never interleave
/// a read-modify-write. The lock is released when the value drops.
pub struct AccountDb {
    root: PathBuf,
    lock_fd: Option<i32>,
    pub passwd: Vec<PasswdEntry>,
    pub shadow: Vec<ShadowEntry>,
    pub group: Vec<GroupEntry>,
}

impl AccountDb {
    /// Lock `/etc/.pwd.lock` under `root` and load all three files.
    /// `/etc/passwd` must exist; a missing shadow/group file loads as
    /// empty (created on first save).
    pub fn open(root: &Path) -> Result<Self, String> {
        let etc = root.join("etc");
        fs::create_dir_all(&etc).map_err(|e| format!("cannot create {etc:?}: {e}"))?;
        let lock_path = etc.join(".pwd.lock");
        let lock_fd = sys::open_locked(&lock_path)
            .map_err(|e| format!("cannot lock account database ({lock_path:?}): {e}"))?;
        let load = |name: &str, required: bool| -> Result<String, String> {
            let p = etc.join(name);
            match fs::read_to_string(&p) {
                Ok(t) => Ok(t),
                Err(e) if e.kind() == io::ErrorKind::NotFound && !required => Ok(String::new()),
                Err(e) => Err(format!("cannot read {p:?}: {e}")),
            }
        };
        let passwd = parse_passwd(&load("passwd", true)?)
            .map_err(|e| format!("account database corrupt: {e}"))?;
        let shadow = parse_shadow(&load("shadow", false)?)
            .map_err(|e| format!("account database corrupt: {e}"))?;
        let group = parse_group(&load("group", false)?)
            .map_err(|e| format!("account database corrupt: {e}"))?;
        Ok(AccountDb {
            root: root.to_path_buf(),
            lock_fd: Some(lock_fd),
            passwd,
            shadow,
            group,
        })
    }

    /// Atomically write all three files: temp file in the same
    /// directory, fsync, rename over, fsync the directory. Modes:
    /// passwd/group 0644, shadow 0600; owner root:root when run as
    /// root. The lock is NOT released (callers may save repeatedly).
    pub fn save(&self) -> Result<(), String> {
        let etc = self.root.join("etc");
        self.write_one(
            &etc.join("passwd"),
            render_passwd(&self.passwd).as_bytes(),
            0o644,
        )?;
        self.write_one(
            &etc.join("shadow"),
            render_shadow(&self.shadow).as_bytes(),
            0o600,
        )?;
        self.write_one(
            &etc.join("group"),
            render_group(&self.group).as_bytes(),
            0o644,
        )?;
        Ok(())
    }

    fn write_one(&self, path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let tmp = path.with_extension(format!("drac-new-{}", std::process::id()));
        let c = CString::new(tmp.as_os_str().as_bytes())
            .map_err(|_| format!("NUL in temp path {tmp:?}"))?;
        let fd = sys::open_raw(
            c.as_ptr(),
            sys::O_WRONLY | sys::O_CREAT | sys::O_EXCL | sys::O_NOFOLLOW | sys::O_CLOEXEC,
            mode,
        );
        if fd < 0 {
            return Err(format!(
                "cannot create temp file {tmp:?}: {}",
                io::Error::last_os_error()
            ));
        }
        let write = (|| -> io::Result<()> {
            // Force the exact mode: open's mode is masked by the
            // caller's umask, and shadow must be exactly 0600.
            sys::fchmod_fd(fd, mode)?;
            sys::write_all_fd(fd, bytes)?;
            sys::fsync_fd(fd)?;
            Ok(())
        })();
        sys::close_raw(fd);
        write.map_err(|e| format!("cannot write {tmp:?}: {e}"))?;
        if sys::euid() == 0 {
            sys::chown_path(&tmp, 0, 0).map_err(|e| format!("cannot chown {tmp:?}: {e}"))?;
        }
        fs::rename(&tmp, path).map_err(|e| format!("cannot install {path:?}: {e}"))?;
        sys::fsync_dir(path.parent().unwrap())
            .map_err(|e| format!("cannot fsync {:?}: {e}", path.parent().unwrap()))?;
        Ok(())
    }

    // ------------------------------------------------------------ lookups

    pub fn find_user(&self, name: &str) -> Option<&PasswdEntry> {
        self.passwd.iter().find(|e| e.name == name)
    }

    pub fn find_user_mut(&mut self, name: &str) -> Option<&mut PasswdEntry> {
        self.passwd.iter_mut().find(|e| e.name == name)
    }

    pub fn find_shadow(&self, name: &str) -> Option<&ShadowEntry> {
        self.shadow.iter().find(|e| e.name == name)
    }

    pub fn find_shadow_mut(&mut self, name: &str) -> Option<&mut ShadowEntry> {
        self.shadow.iter_mut().find(|e| e.name == name)
    }

    pub fn find_group(&self, name: &str) -> Option<&GroupEntry> {
        self.group.iter().find(|e| e.name == name)
    }

    pub fn find_group_mut(&mut self, name: &str) -> Option<&mut GroupEntry> {
        self.group.iter_mut().find(|e| e.name == name)
    }

    /// First free uid in the system (100–999) or user (1000–59999) range.
    pub fn next_uid(&self, system: bool) -> Result<u32, String> {
        let (lo, hi) = if system {
            (100, SYSTEM_UID_MAX)
        } else {
            (USER_UID_MIN, USER_UID_MAX)
        };
        let used: HashSet<u32> = self.passwd.iter().map(|e| e.uid).collect();
        (lo..=hi)
            .find(|u| !used.contains(u))
            .ok_or_else(|| format!("no free uid in {lo}..={hi}"))
    }

    /// First free gid in the system or user range.
    pub fn next_gid(&self, system: bool) -> Result<u32, String> {
        let (lo, hi) = if system {
            (100, SYSTEM_UID_MAX)
        } else {
            (USER_UID_MIN, USER_UID_MAX)
        };
        let used: HashSet<u32> = self.group.iter().map(|g| g.gid).collect();
        (lo..=hi)
            .find(|g| !used.contains(g))
            .ok_or_else(|| format!("no free gid in {lo}..={hi}"))
    }

    // ----------------------------------------------------------- mutations

    /// Add a user. Allocates uid/gid when not given; creates the
    /// private group (same name) when `gid` is not given. The shadow
    /// entry starts with `spec.hash` (`!` = locked, the default).
    pub fn add_user(&mut self, spec: &NewUser) -> Result<(), String> {
        validate_name(&spec.name)?;
        if spec.name == "root" {
            return Err("cannot create a second 'root' user".to_string());
        }
        if self.find_user(&spec.name).is_some() {
            return Err(format!("user '{}' already exists", spec.name));
        }
        if spec.home.is_empty() || !spec.home.starts_with('/') {
            return Err(format!("home '{}' must be an absolute path", spec.home));
        }
        if spec.shell.is_empty() || !spec.shell.starts_with('/') {
            return Err(format!("shell '{}' must be an absolute path", spec.shell));
        }
        let uid = match spec.uid {
            Some(u) => {
                if self.passwd.iter().any(|e| e.uid == u) {
                    return Err(format!("uid {u} is already in use"));
                }
                u
            }
            None => self.next_uid(spec.system)?,
        };
        let gid = match spec.gid {
            Some(g) => {
                if self.group.iter().all(|e| e.gid != g) {
                    return Err(format!("no group with gid {g}"));
                }
                g
            }
            None => {
                // Private group: same name as the user.
                let g = self.next_gid(spec.system)?;
                self.group.push(GroupEntry {
                    name: spec.name.clone(),
                    passwd: "x".to_string(),
                    gid: g,
                    members: vec![],
                });
                g
            }
        };
        self.passwd.push(PasswdEntry {
            name: spec.name.clone(),
            passwd: "x".to_string(),
            uid,
            gid,
            gecos: spec.gecos.clone(),
            home: spec.home.clone(),
            shell: spec.shell.clone(),
        });
        self.shadow.push(ShadowEntry {
            name: spec.name.clone(),
            hash: spec.hash.clone(),
            lastchg: Some(today_days()),
            min: Some(0),
            max: Some(99999),
            warn: Some(7),
            inactive: None,
            expire: None,
            flag: String::new(),
        });
        Ok(())
    }

    /// Remove a user: passwd + shadow entries, membership in every
    /// group, and the private group when it is the user's own (same
    /// name, same gid, no other members). Returns the home path so the
    /// caller can remove it when asked (`userdel -r`).
    pub fn remove_user(&mut self, name: &str) -> Result<RemovedUser, String> {
        let entry = self
            .find_user(name)
            .ok_or_else(|| format!("no such user '{name}'"))?
            .clone();
        if entry.uid == 0 {
            return Err("refusing to remove uid 0".to_string());
        }
        self.passwd.retain(|e| e.name != name);
        self.shadow.retain(|e| e.name != name);
        for g in self.group.iter_mut() {
            g.members.retain(|m| m != name);
        }
        let mut private_group_removed = false;
        if let Some(g) = self.group.iter().find(|g| g.name == name) {
            if g.gid == entry.gid && g.members.is_empty() {
                self.group.retain(|x| x.name != name);
                private_group_removed = true;
            }
        }
        Ok(RemovedUser {
            home: PathBuf::from(entry.home),
            private_group_removed,
        })
    }

    /// Rename a user (passwd, shadow, and every group membership).
    pub fn rename_user(&mut self, old: &str, new: &str) -> Result<(), String> {
        validate_name(new)?;
        if self.find_user(new).is_some() {
            return Err(format!("user '{new}' already exists"));
        }
        let entry = self
            .find_user_mut(old)
            .ok_or_else(|| format!("no such user '{old}'"))?;
        entry.name = new.to_string();
        if let Some(s) = self.find_shadow_mut(old) {
            s.name = new.to_string();
        }
        for g in self.group.iter_mut() {
            for m in g.members.iter_mut() {
                if m == old {
                    *m = new.to_string();
                }
            }
            if g.name == old {
                g.name = new.to_string();
            }
        }
        Ok(())
    }

    /// Set a user's password hash (full `$6$...` string, or `!`/`*`).
    /// Updates `lastchg` to today.
    pub fn set_password(&mut self, name: &str, hash: &str) -> Result<(), String> {
        let s = self
            .find_shadow_mut(name)
            .ok_or_else(|| format!("no such user '{name}'"))?;
        s.hash = hash.to_string();
        s.lastchg = Some(today_days());
        Ok(())
    }

    /// Lock an account: prefix the hash with `!` (idempotent).
    pub fn lock_account(&mut self, name: &str) -> Result<(), String> {
        let s = self
            .find_shadow_mut(name)
            .ok_or_else(|| format!("no such user '{name}'"))?;
        if !s.hash.starts_with('!') {
            s.hash = format!("!{}", s.hash);
        }
        Ok(())
    }

    /// Unlock an account: strip one leading `!`. A hash of exactly
    /// `!` becomes empty (passwordless) — the caller must set a
    /// password afterwards; `passwd -u` refuses that case.
    pub fn unlock_account(&mut self, name: &str) -> Result<(), String> {
        let s = self
            .find_shadow_mut(name)
            .ok_or_else(|| format!("no such user '{name}'"))?;
        if let Some(rest) = s.hash.strip_prefix('!') {
            if rest.is_empty() {
                return Err(format!(
                    "user '{name}' has no password to unlock with; set one first"
                ));
            }
            s.hash = rest.to_string();
            Ok(())
        } else {
            Err(format!("user '{name}' is not locked"))
        }
    }

    /// Add a group, allocating a gid when not given.
    pub fn add_group(&mut self, spec: &NewGroup) -> Result<(), String> {
        validate_name(&spec.name)?;
        if self.find_group(&spec.name).is_some() {
            return Err(format!("group '{}' already exists", spec.name));
        }
        let gid = match spec.gid {
            Some(g) => {
                if self.group.iter().any(|e| e.gid == g) {
                    return Err(format!("gid {g} is already in use"));
                }
                g
            }
            None => self.next_gid(spec.system)?,
        };
        self.group.push(GroupEntry {
            name: spec.name.clone(),
            passwd: "x".to_string(),
            gid,
            members: vec![],
        });
        Ok(())
    }

    /// Remove a group. Refused when it is any user's primary group.
    pub fn remove_group(&mut self, name: &str) -> Result<(), String> {
        let g = self
            .find_group(name)
            .ok_or_else(|| format!("no such group '{name}'"))?;
        if self.passwd.iter().any(|e| e.gid == g.gid) {
            return Err(format!(
                "group '{name}' is the primary group of a user; remove the user first"
            ));
        }
        self.group.retain(|x| x.name != name);
        Ok(())
    }

    /// Rename a group.
    pub fn rename_group(&mut self, old: &str, new: &str) -> Result<(), String> {
        validate_name(new)?;
        if self.find_group(new).is_some() {
            return Err(format!("group '{new}' already exists"));
        }
        let g = self
            .find_group_mut(old)
            .ok_or_else(|| format!("no such group '{old}'"))?;
        g.name = new.to_string();
        Ok(())
    }

    /// Add `user` to group `group` (idempotent).
    pub fn add_to_group(&mut self, user: &str, group: &str) -> Result<(), String> {
        if self.find_user(user).is_none() {
            return Err(format!("no such user '{user}'"));
        }
        let g = self
            .find_group_mut(group)
            .ok_or_else(|| format!("no such group '{group}'"))?;
        if !g.members.iter().any(|m| m == user) {
            g.members.push(user.to_string());
        }
        Ok(())
    }

    /// Remove `user` from group `group` (idempotent).
    pub fn remove_from_group(&mut self, user: &str, group: &str) -> Result<(), String> {
        let g = self
            .find_group_mut(group)
            .ok_or_else(|| format!("no such group '{group}'"))?;
        g.members.retain(|m| m != user);
        Ok(())
    }
}

impl Drop for AccountDb {
    fn drop(&mut self) {
        if let Some(fd) = self.lock_fd.take() {
            sys::close_locked(fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:dracOS test user:/home/drac:/bin/dracsh\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n";
    const SHADOW: &str = "root:$6$dOF4PvhUJ8H4fzjX$utembSiToY/KTayG2h9LwuTE.2jpkSA8.KZAXvGf7gnoP96AWGkVv7thDTB5V9cVpA30c8/UaY32Zwi74aKKG/:20000:0:99999:7:::\ndrac::20000:0:99999:7:::\nlocked:!:20000:0:99999:7:::\n";
    const GROUP: &str = "root:x:0:\ndrac:x:1000:\nwheel:x:10:drac,root\n";

    fn tmp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracaccount-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("etc")).unwrap();
        fs::write(dir.join("etc/passwd"), PASSWD).unwrap();
        fs::write(dir.join("etc/shadow"), SHADOW).unwrap();
        fs::write(dir.join("etc/group"), GROUP).unwrap();
        dir
    }

    #[test]
    fn passwd_parses_and_renders() {
        let m = parse_passwd(PASSWD).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1].uid, 1000);
        assert_eq!(m[1].home, "/home/drac");
        assert_eq!(render_passwd(&m), PASSWD);
    }

    #[test]
    fn passwd_malformed_rejected() {
        assert!(parse_passwd("bad:line:only\n").is_err());
        assert!(parse_passwd("x:x:notanumber:0::/:/bin/sh\n").is_err());
        assert!(parse_passwd("a:x:1:1::/:/bin/sh\na:x:1:1::/:/bin/sh\n").is_err());
        assert!(parse_passwd("a:x:1:1::/:/bin/sh\nb:x:1:1::/:/bin/sh\n").is_err());
    }

    #[test]
    fn shadow_parses_and_renders() {
        let m = parse_shadow(SHADOW).unwrap();
        assert_eq!(m.len(), 3);
        assert!(m[0].hash.starts_with("$6$"));
        assert_eq!(m[0].lastchg, Some(20000));
        assert_eq!(m[0].max, Some(99999));
        assert_eq!(m[1].hash, "");
        assert_eq!(m[2].hash, "!");
        assert_eq!(render_shadow(&m), SHADOW);
    }

    #[test]
    fn shadow_malformed_rejected() {
        // 8 fields, not 9.
        assert!(parse_shadow("a:$6$x:1:0:99999:7::\n").is_err());
        // Bad numeric field.
        assert!(parse_shadow("a:$6$x:notanum:0:99999:7:::\n").is_err());
        assert!(parse_shadow("a:$6$x:1:0:99999:7:::\na:$6$y:1:0:99999:7:::\n").is_err());
    }

    #[test]
    fn group_parses_and_renders() {
        let m = parse_group(GROUP).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(supplementary_gids(&m, "drac"), vec![10]);
        assert_eq!(supplementary_gids(&m, "root"), vec![10]);
        assert!(supplementary_gids(&m, "nobody").is_empty());
        assert_eq!(render_group(&m), GROUP);
    }

    #[test]
    fn names_validated() {
        assert!(validate_name("drac").is_ok());
        assert!(validate_name("_sys").is_ok());
        assert!(validate_name("a-b_c9").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("Drac").is_err());
        assert!(validate_name("9drac").is_err());
        assert!(validate_name("dr ac").is_err());
        assert!(validate_name("drac:evil").is_err());
        assert!(validate_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn password_policy() {
        assert!(check_password_policy("correct horse", "drac").is_ok());
        assert!(check_password_policy("", "drac").is_err());
        assert!(check_password_policy("short", "drac").is_err());
        assert!(check_password_policy("drac", "drac").is_err());
        assert!(check_password_policy("12345678", "drac").is_ok());
    }

    #[test]
    fn password_policy_custom_minlen() {
        // M2: dracpam reads minlen= from /etc/dracpam.conf.
        assert!(check_password_policy_len("ten_chars!", "drac", 12).is_err());
        assert!(check_password_policy_len("twelve_chars", "drac", 12).is_ok());
        assert!(check_password_policy_len("twelve_chars", "twelve_chars", 12).is_err());
        assert!(check_password_policy_len("", "drac", 1).is_err());
        // minlen 1 still requires non-empty and not-the-username.
        assert!(check_password_policy_len("x", "drac", 1).is_ok());
    }

    #[test]
    fn crypt_round_trip() {
        let hash = hash_password("correct horse battery staple").unwrap();
        assert!(hash.starts_with("$6$"));
        assert!(verify_password("correct horse battery staple", &hash).unwrap());
        assert!(!verify_password("wrong password", &hash).unwrap());
        assert!(!verify_password("anything", "!").unwrap());
        assert!(!verify_password("anything", "*").unwrap());
        assert!(!verify_password("anything", "").unwrap());
        // Constant-time compare: same length, one char differs.
        assert!(!constant_time_eq("abc", "abd"));
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    #[test]
    fn db_add_user_and_save_round_trip() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        assert_eq!(db.next_uid(false).unwrap(), 1001);
        db.add_user(&NewUser {
            name: "alice".to_string(),
            uid: None,
            gid: None,
            gecos: "Alice".to_string(),
            home: "/home/alice".to_string(),
            shell: "/bin/dracsh".to_string(),
            system: false,
            hash: "!".to_string(),
        })
        .unwrap();
        assert_eq!(db.find_user("alice").unwrap().uid, 1001);
        assert_eq!(db.find_user("alice").unwrap().gid, 1001);
        assert!(db.find_group("alice").is_some());
        db.save().unwrap();
        drop(db);
        // Re-open and confirm the files round-tripped.
        let db2 = AccountDb::open(&root).unwrap();
        assert_eq!(db2.find_user("alice").unwrap().home, "/home/alice");
        assert_eq!(db2.find_shadow("alice").unwrap().hash, "!");
        // Modes: shadow 0600, passwd/group 0644.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(root.join("etc/shadow"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(root.join("etc/passwd"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_add_user_rejections() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        // Duplicate name.
        assert!(db
            .add_user(&NewUser {
                name: "drac".to_string(),
                uid: None,
                gid: None,
                gecos: String::new(),
                home: "/home/drac".to_string(),
                shell: "/bin/dracsh".to_string(),
                system: false,
                hash: "!".to_string(),
            })
            .is_err());
        // Duplicate uid.
        assert!(db
            .add_user(&NewUser {
                name: "bob".to_string(),
                uid: Some(1000),
                gid: None,
                gecos: String::new(),
                home: "/home/bob".to_string(),
                shell: "/bin/dracsh".to_string(),
                system: false,
                hash: "!".to_string(),
            })
            .is_err());
        // Unknown gid.
        assert!(db
            .add_user(&NewUser {
                name: "bob".to_string(),
                uid: None,
                gid: Some(4242),
                gecos: String::new(),
                home: "/home/bob".to_string(),
                shell: "/bin/dracsh".to_string(),
                system: false,
                hash: "!".to_string(),
            })
            .is_err());
        // Bad name / relative home.
        assert!(db
            .add_user(&NewUser {
                name: "Bob".to_string(),
                uid: None,
                gid: None,
                gecos: String::new(),
                home: "/home/bob".to_string(),
                shell: "/bin/dracsh".to_string(),
                system: false,
                hash: "!".to_string(),
            })
            .is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_remove_user_cleans_up() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        db.add_user(&NewUser {
            name: "alice".to_string(),
            uid: None,
            gid: None,
            gecos: String::new(),
            home: "/home/alice".to_string(),
            shell: "/bin/dracsh".to_string(),
            system: false,
            hash: "!".to_string(),
        })
        .unwrap();
        db.add_to_group("alice", "wheel").unwrap();
        let removed = db.remove_user("alice").unwrap();
        assert_eq!(removed.home, PathBuf::from("/home/alice"));
        assert!(removed.private_group_removed);
        assert!(db.find_user("alice").is_none());
        assert!(db.find_shadow("alice").is_none());
        assert!(db.find_group("alice").is_none());
        assert!(!db
            .find_group("wheel")
            .unwrap()
            .members
            .contains(&"alice".to_string()));
        // Refuse uid 0.
        assert!(db.remove_user("root").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_lock_and_unlock() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        // Give drac a real password, then lock/unlock round-trips it.
        let hash = hash_password("correct horse battery staple").unwrap();
        db.set_password("drac", &hash).unwrap();
        db.lock_account("drac").unwrap();
        assert!(db.find_shadow("drac").unwrap().hash.starts_with('!'));
        db.lock_account("drac").unwrap(); // idempotent
        db.unlock_account("drac").unwrap();
        assert_eq!(db.find_shadow("drac").unwrap().hash, hash);
        assert!(verify_password("correct horse battery staple", &hash).unwrap());
        // Unlocking an account that was never given a password fails
        // (its hash is exactly "!" — there is nothing to unlock to).
        assert!(db.lock_account("locked").is_ok());
        assert!(db.unlock_account("locked").is_err());
        // Unlocking an account that is not locked fails.
        assert!(db.unlock_account("drac").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_groups() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        db.add_group(&NewGroup {
            name: "devs".to_string(),
            gid: None,
            system: false,
        })
        .unwrap();
        assert_eq!(db.find_group("devs").unwrap().gid, 1001);
        assert!(db
            .add_group(&NewGroup {
                name: "devs".to_string(),
                gid: None,
                system: false,
            })
            .is_err());
        db.add_to_group("drac", "devs").unwrap();
        db.add_to_group("drac", "devs").unwrap(); // idempotent
        assert_eq!(db.find_group("devs").unwrap().members, vec!["drac"]);
        db.rename_group("devs", "hackers").unwrap();
        assert!(db.find_group("devs").is_none());
        // Refuse removing a primary group.
        assert!(db.remove_group("drac").is_err());
        db.remove_from_group("drac", "hackers").unwrap();
        db.remove_group("hackers").unwrap();
        assert!(db.find_group("hackers").is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_rename_user() {
        let root = tmp_root();
        let mut db = AccountDb::open(&root).unwrap();
        db.rename_user("drac", "draco").unwrap();
        assert!(db.find_user("drac").is_none());
        assert!(db.find_user("draco").unwrap().uid == 1000);
        assert!(db.find_shadow("draco").is_some());
        assert_eq!(
            db.find_group("wheel").unwrap().members,
            vec!["draco", "root"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn db_lock_is_exclusive() {
        let root = tmp_root();
        let _db = AccountDb::open(&root).unwrap();
        // Second open in the same process must fail (flock is held).
        assert!(AccountDb::open(&root).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn open_flag_values_match_kernel_abi() {
        // Tripwire for the Phase 10 M2 aarch64 bug: O_DIRECTORY and
        // O_NOFOLLOW are arch-dependent (kernel
        // arch/arm64/include/uapi/asm/fcntl.h + glibc aarch64
        // bits/fcntl.h). The asm-generic values are wrong on
        // aarch64/arm — O_DIRECTORY 00200000 is read by the kernel
        // as O_DIRECT (fsync_dir fails EINVAL) and O_NOFOLLOW
        // 00400000 is read as O_LARGEFILE (the account-DB symlink
        // guard silently stops working). If this test fails on a
        // target, the constants in sys.rs were "fixed" back to the
        // x86 values — do not do that; fix the test's expectation
        // only if the kernel/glibc headers for that arch change.
        #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
        {
            assert_eq!(sys::O_DIRECTORY, 0o40000);
            assert_eq!(sys::O_NOFOLLOW, 0o100000);
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
        {
            assert_eq!(sys::O_DIRECTORY, 0o200000);
            assert_eq!(sys::O_NOFOLLOW, 0o400000);
        }
        // Universal on every Linux arch we target.
        assert_eq!(sys::O_RDONLY, 0);
        assert_eq!(sys::O_WRONLY, 1);
        assert_eq!(sys::O_RDWR, 2);
        assert_eq!(sys::O_CREAT, 0o100);
        assert_eq!(sys::O_EXCL, 0o200);
        assert_eq!(sys::O_TRUNC, 0o1000);
        assert_eq!(sys::O_CLOEXEC, 0o2000000);
    }
}
