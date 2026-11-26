//! `dracpam` — the dracOS PAM-compatible auth stack (Phase 7 M2).
//!
//! No libpam in the sysroot and no C modules: this crate is the PAM
//! service/module *shape*, Rust-native. Config `/etc/dracpam.conf`
//! holds one stack per service (`login`, `dracdo`, `dracpol`,
//! `passwd`), four facilities (auth/account/session/password), and
//! modules compiled in, never `dlopen`ed — no unsigned code is ever
//! loaded into an auth process (a deliberate hardening decision).
//!
//! Built-in modules: `pam_unix` (crypt verify via dracaccount,
//! locked/expired checks, password policy + set), `pam_deny`,
//! `pam_permit`, `pam_nologin` (`/etc/nologin` blocks non-root
//! logins), `pam_drackey` (Phase 7 M4: session open runs `drackey
//! unlock --login <user>` with the login password on stdin so the
//! vault key lands in `/run/user/<uid>/drackey.key`; session close
//! runs `drackey lock --login <user>`). Fail-closed: an unknown
//! malformed config denies. A *missing* config file falls back to the
//! built-in default (`dracpam.conf` in this crate — the Phase 7 M6
//! rootfs installs that same file, so the fallback IS the shipped
//! config, not a weaker one).
//!
//! Behaviour change vs Phase 2: `pam_unix` auth rejects empty
//! (passwordless) hashes — there is no `nullok` in v1. Test images
//! must set a real password for the login user (the M6 rootfs does).
//! Password policy lives in the password facility: minimum length 8
//! by default (`minlen=` in the config), must differ from the
//! username, empty passwords rejected at set time — one policy,
//! [`dracaccount::check_password_policy_len`].

use dracaccount::{today_days, AccountDb};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The built-in default config (the file shipped as `/etc/dracpam.conf`).
pub const DEFAULT_CONFIG: &str = include_str!("../dracpam.conf");

/// One of the four PAM facilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Facility {
    Auth,
    Account,
    Session,
    Password,
}

impl Facility {
    fn parse(s: &str) -> Option<Facility> {
        match s {
            "auth" => Some(Facility::Auth),
            "account" => Some(Facility::Account),
            "session" => Some(Facility::Session),
            "password" => Some(Facility::Password),
            _ => None,
        }
    }
}

/// PAM control flags (standard semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Failure is recorded, the stack continues, the facility fails
    /// at the end unless a later `sufficient` already succeeded.
    Required,
    /// Failure returns immediately.
    Requisite,
    /// Success returns immediately, unless a previous `required`
    /// module already failed.
    Sufficient,
    /// Result is ignored.
    Optional,
}

impl Control {
    fn parse(s: &str) -> Option<Control> {
        match s {
            "required" => Some(Control::Required),
            "requisite" => Some(Control::Requisite),
            "sufficient" => Some(Control::Sufficient),
            "optional" => Some(Control::Optional),
            _ => None,
        }
    }
}

/// Modules compiled into the stack. Never loaded from disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    PamUnix,
    PamDeny,
    PamPermit,
    PamNologin,
    PamDrackey,
}

impl ModuleKind {
    fn parse(s: &str) -> Option<ModuleKind> {
        match s {
            "pam_unix.so" => Some(ModuleKind::PamUnix),
            "pam_deny.so" => Some(ModuleKind::PamDeny),
            "pam_permit.so" => Some(ModuleKind::PamPermit),
            "pam_nologin.so" => Some(ModuleKind::PamNologin),
            "pam_drackey.so" => Some(ModuleKind::PamDrackey),
            _ => None,
        }
    }
}

/// One rule in a service stack: `service facility control module [args]`.
#[derive(Debug, Clone)]
pub struct StackEntry {
    pub facility: Facility,
    pub control: Control,
    pub module: ModuleKind,
    /// `key=value` arguments (only `minlen=` exists in v1, for
    /// `pam_unix` in the password facility).
    pub args: Vec<(String, String)>,
}

/// The parsed `/etc/dracpam.conf`: service name → ordered stack.
#[derive(Debug, Clone)]
pub struct Config {
    pub stacks: HashMap<String, Vec<StackEntry>>,
}

impl Config {
    /// Parse config text. Strict: a malformed line, an unknown
    /// facility/control/module, a bad service name, or a bad argument
    /// is an error — the caller must fail closed.
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut stacks: HashMap<String, Vec<StackEntry>> = HashMap::new();
        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 {
                return Err(format!(
                    "dracpam.conf:{}: expected 'service facility control module [args]', got: {line}",
                    lineno + 1
                ));
            }
            let service = fields[0];
            if service.len() > 32
                || !service
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(format!(
                    "dracpam.conf:{}: bad service name '{service}'",
                    lineno + 1
                ));
            }
            let facility = Facility::parse(fields[1]).ok_or_else(|| {
                format!(
                    "dracpam.conf:{}: unknown facility '{}'",
                    lineno + 1,
                    fields[1]
                )
            })?;
            let control = Control::parse(fields[2]).ok_or_else(|| {
                format!(
                    "dracpam.conf:{}: unknown control '{}'",
                    lineno + 1,
                    fields[2]
                )
            })?;
            let module = ModuleKind::parse(fields[3]).ok_or_else(|| {
                format!(
                    "dracpam.conf:{}: unknown module '{}'",
                    lineno + 1,
                    fields[3]
                )
            })?;
            let mut args = Vec::new();
            for tok in &fields[4..] {
                let (k, v) = tok.split_once('=').ok_or_else(|| {
                    format!(
                        "dracpam.conf:{}: argument '{tok}' must be key=value",
                        lineno + 1
                    )
                })?;
                if !k
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    || k.is_empty()
                {
                    return Err(format!(
                        "dracpam.conf:{}: bad argument key '{k}'",
                        lineno + 1
                    ));
                }
                match module {
                    ModuleKind::PamUnix => {
                        if k != "minlen" {
                            return Err(format!(
                                "dracpam.conf:{}: unknown argument '{k}' for pam_unix.so",
                                lineno + 1
                            ));
                        }
                        let n: usize = v.parse().map_err(|_| {
                            format!(
                                "dracpam.conf:{}: minlen must be a number, got '{v}'",
                                lineno + 1
                            )
                        })?;
                        if !(1..=128).contains(&n) {
                            return Err(format!(
                                "dracpam.conf:{}: minlen {n} out of range 1..=128",
                                lineno + 1
                            ));
                        }
                    }
                    _ => {
                        return Err(format!(
                            "dracpam.conf:{}: module does not take arguments, got '{tok}'",
                            lineno + 1
                        ));
                    }
                }
                args.push((k.to_string(), v.to_string()));
            }
            stacks
                .entry(service.to_string())
                .or_default()
                .push(StackEntry {
                    facility,
                    control,
                    module,
                    args,
                });
        }
        Ok(Config { stacks })
    }

    /// The built-in default config.
    pub fn default() -> Config {
        Config::parse(DEFAULT_CONFIG).expect("built-in dracpam.conf must parse")
    }

    /// The stack for `service` + `facility`: `None` when the service
    /// is unknown; an empty slice when the service is known but has
    /// no rules for this facility (an empty stack succeeds).
    pub fn stack(&self, service: &str, facility: Facility) -> Option<Vec<&StackEntry>> {
        let entries = self.stacks.get(service)?;
        Some(entries.iter().filter(|e| e.facility == facility).collect())
    }
}

/// What a stack run needs: the user, and the secret(s) for the
/// facility being run. Passwords are borrowed, never stored.
struct Ctx<'a> {
    user: &'a str,
    /// Auth facility input.
    password: Option<&'a str>,
    /// Password facility input.
    new_password: Option<&'a str>,
    /// True when the session facility is being *opened* (false on
    /// close, and for every other facility). `pam_drackey` uses this
    /// to tell unlock from lock.
    session_open: bool,
}

/// The PAM handle: a filesystem root plus the parsed config.
/// The root is `/` on a live system; tests pass a scratch root
/// (same pattern as `DRAC_ACCOUNT_ROOT`).
pub struct Pam {
    root: PathBuf,
    config: Config,
}

impl Pam {
    /// Open the live system: root `/`, config from
    /// `/etc/dracpam.conf` (missing file → built-in default).
    pub fn system() -> Result<Pam, String> {
        Pam::open(Path::new("/"))
    }

    /// Open `root`: config from `<root>/etc/dracpam.conf`, or the
    /// built-in default when the file is absent. A present but
    /// malformed file is an error (fail closed).
    pub fn open(root: &Path) -> Result<Pam, String> {
        let path = root.join("etc/dracpam.conf");
        let config = match fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text).map_err(|e| format!("{path:?}: {e}"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(format!("cannot read {path:?}: {e}")),
        };
        Ok(Pam {
            root: root.to_path_buf(),
            config,
        })
    }

    /// Open with an explicit config (tests).
    pub fn open_with_config(root: &Path, config: Config) -> Pam {
        Pam {
            root: root.to_path_buf(),
            config,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Run the auth facility for `service`: `password` is verified
    /// against the shadow hash. `Err` on any failure — the caller
    /// must print only a generic "Login incorrect", never the detail.
    pub fn authenticate(&self, service: &str, user: &str, password: &str) -> Result<(), String> {
        let ctx = Ctx {
            user,
            password: Some(password),
            new_password: None,
            session_open: false,
        };
        self.run_stack(service, Facility::Auth, &ctx)
    }

    /// Run the account facility: locked / expired / nologin checks.
    pub fn acct_mgmt(&self, service: &str, user: &str) -> Result<(), String> {
        let ctx = Ctx {
            user,
            password: None,
            new_password: None,
            session_open: false,
        };
        self.run_stack(service, Facility::Account, &ctx)
    }

    /// Run the session facility (open).
    pub fn open_session(&self, service: &str, user: &str) -> Result<(), String> {
        let ctx = Ctx {
            user,
            password: None,
            new_password: None,
            session_open: true,
        };
        self.run_stack(service, Facility::Session, &ctx)
    }

    /// Run the session facility (open) with the password the user
    /// just authenticated with. `draclogin` calls this so
    /// `pam_drackey` can unlock the vault at login: the password is
    /// fed to `drackey unlock --login` on stdin, never argv/env.
    /// The caller must zeroize the password after this returns.
    pub fn open_session_with_password(
        &self,
        service: &str,
        user: &str,
        password: &str,
    ) -> Result<(), String> {
        let ctx = Ctx {
            user,
            password: Some(password),
            new_password: None,
            session_open: true,
        };
        self.run_stack(service, Facility::Session, &ctx)
    }

    /// Run the session facility (close).
    pub fn close_session(&self, service: &str, user: &str) -> Result<(), String> {
        let ctx = Ctx {
            user,
            password: None,
            new_password: None,
            session_open: false,
        };
        self.run_stack(service, Facility::Session, &ctx)
    }

    /// Change `user`'s password through the password facility — the
    /// `pam_chauthtok` shape. When `old_password` is `Some`, the auth
    /// facility first proves the caller knows the current password
    /// (non-root self-change); `None` skips that proof (root setting
    /// another user's password). The password facility checks policy
    /// (`minlen=` from the config) and writes the new hash. Password
    /// *history* is not in v1 (design-doc debt).
    pub fn change_password(
        &self,
        service: &str,
        user: &str,
        old_password: Option<&str>,
        new_password: &str,
    ) -> Result<(), String> {
        if let Some(old) = old_password {
            self.authenticate(service, user, old)
                .map_err(|_| "current password is incorrect".to_string())?;
        }
        let ctx = Ctx {
            user,
            password: None,
            new_password: Some(new_password),
            session_open: false,
        };
        self.run_stack(service, Facility::Password, &ctx)
    }

    // ------------------------------------------------------------ stack

    fn run_stack(&self, service: &str, facility: Facility, ctx: &Ctx) -> Result<(), String> {
        let entries = self
            .config
            .stack(service, facility)
            .ok_or_else(|| format!("unknown dracpam service '{service}'"))?;
        let mut required_failed = false;
        let mut first_err: Option<String> = None;
        for entry in entries {
            let r = self.run_module(entry, facility, ctx);
            match entry.control {
                Control::Required => {
                    if let Err(e) = r {
                        required_failed = true;
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
                Control::Requisite => {
                    if let Err(e) = r {
                        return Err(e);
                    }
                }
                Control::Sufficient => {
                    if r.is_ok() && !required_failed {
                        return Ok(());
                    }
                }
                Control::Optional => {}
            }
        }
        if required_failed {
            Err(first_err.unwrap_or_else(|| "authentication failed".to_string()))
        } else {
            Ok(())
        }
    }

    fn run_module(&self, entry: &StackEntry, facility: Facility, ctx: &Ctx) -> Result<(), String> {
        match entry.module {
            ModuleKind::PamDeny => Err("denied by pam_deny".to_string()),
            ModuleKind::PamPermit => Ok(()),
            ModuleKind::PamUnix => self.pam_unix(entry, facility, ctx),
            ModuleKind::PamNologin => self.pam_nologin(facility, ctx),
            ModuleKind::PamDrackey => self.pam_drackey(facility, ctx),
        }
    }

    // ----------------------------------------------------------- modules

    fn pam_unix(&self, entry: &StackEntry, facility: Facility, ctx: &Ctx) -> Result<(), String> {
        match facility {
            Facility::Auth => {
                let password = ctx.password.ok_or("no password supplied")?;
                let shadow = self.read_shadow()?;
                let entry = shadow
                    .iter()
                    .find(|e| e.name == ctx.user)
                    .ok_or_else(|| "authentication failed".to_string())?;
                if entry.hash.is_empty() {
                    // No nullok in v1: passwordless accounts cannot
                    // authenticate (Phase 2 behaviour changes here).
                    return Err("passwordless account cannot authenticate".to_string());
                }
                if dracaccount::is_locked(&entry.hash) {
                    return Err("account is locked".to_string());
                }
                match dracaccount::verify_password(password, &entry.hash) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err("authentication failed".to_string()),
                    Err(e) => Err(format!("crypt(3) failed: {e}")),
                }
            }
            Facility::Account => {
                let shadow = self.read_shadow()?;
                let entry = shadow
                    .iter()
                    .find(|e| e.name == ctx.user)
                    .ok_or_else(|| format!("no shadow entry for '{}'", ctx.user))?;
                if dracaccount::is_locked(&entry.hash) {
                    return Err("account is locked".to_string());
                }
                let today = today_days();
                if let Some(expire) = entry.expire {
                    if today >= expire {
                        return Err("account expired".to_string());
                    }
                }
                if let (Some(lastchg), Some(max)) = (entry.lastchg, entry.max) {
                    // Password expiry, with the inactive grace period:
                    // login is refused only past lastchg + max +
                    // inactive (inactive None = no grace).
                    let deadline = lastchg + max + entry.inactive.unwrap_or(0);
                    if today > deadline {
                        return Err("password expired".to_string());
                    }
                }
                Ok(())
            }
            Facility::Session => Ok(()),
            Facility::Password => {
                let new = ctx.new_password.ok_or("no new password supplied")?;
                let minlen = entry
                    .args
                    .iter()
                    .find(|(k, _)| k == "minlen")
                    .and_then(|(_, v)| v.parse::<usize>().ok())
                    .unwrap_or(dracaccount::MIN_PASSWORD_LEN);
                dracaccount::check_password_policy_len(new, ctx.user, minlen)?;
                let hash = dracaccount::hash_password(new)
                    .map_err(|e| format!("cannot hash password: {e}"))?;
                let mut db = AccountDb::open(&self.root)
                    .map_err(|e| format!("cannot open account database: {e}"))?;
                db.set_password(ctx.user, &hash)?;
                db.save()?;
                Ok(())
            }
        }
    }

    /// `pam_drackey` (Phase 7 M4, session facility only).
    ///
    /// Open: spawn `drackey unlock --login <user>` with the login
    /// password on stdin (never argv/env) so the vault key lands in
    /// `/run/user/<uid>/drackey.key`. A failed unlock is an error —
    /// the stack's control flag decides what that means (the
    /// default config marks this module `optional`, so a wrong
    /// password or a missing `drackey` binary never blocks a login).
    /// A missing vault is not an error at all: `unlock --login`
    /// exits 0 silently when there is nothing to unlock.
    ///
    /// Close: spawn `drackey lock --login <user>`; best effort, the
    /// session never fails at close time.
    fn pam_drackey(&self, facility: Facility, ctx: &Ctx) -> Result<(), String> {
        if facility != Facility::Session {
            return Ok(());
        }
        let bin = drackey_bin();
        if ctx.session_open {
            let password = ctx
                .password
                .ok_or("pam_drackey: no password supplied for vault unlock")?;
            let mut child = std::process::Command::new(&bin)
                .arg("unlock")
                .arg("--login")
                .arg(ctx.user)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("pam_drackey: cannot run {bin}: {e}"))?;
            {
                use std::io::Write;
                let mut stdin = child
                    .stdin
                    .take()
                    .ok_or("pam_drackey: cannot open drackey stdin")?;
                stdin
                    .write_all(password.as_bytes())
                    .and_then(|_| stdin.write_all(b"\n"))
                    .map_err(|e| format!("pam_drackey: cannot send password: {e}"))?;
            }
            let status = child
                .wait()
                .map_err(|e| format!("pam_drackey: cannot wait for {bin}: {e}"))?;
            if status.success() {
                Ok(())
            } else {
                Err("pam_drackey: vault unlock failed".to_string())
            }
        } else {
            // Close: best effort, never fails the session. stdin is
            // /dev/null (not inherited): a lock child must never
            // block reading the caller's stdin.
            let _ = std::process::Command::new(&bin)
                .arg("lock")
                .arg("--login")
                .arg(ctx.user)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            Ok(())
        }
    }

    fn pam_nologin(&self, facility: Facility, ctx: &Ctx) -> Result<(), String> {
        if facility != Facility::Account {
            return Ok(());
        }
        let nologin = self.root.join("etc/nologin");
        if fs::metadata(&nologin).is_err() {
            return Ok(());
        }
        let passwd = self.read_passwd()?;
        let entry = passwd
            .iter()
            .find(|e| e.name == ctx.user)
            .ok_or_else(|| format!("no passwd entry for '{}'", ctx.user))?;
        if entry.uid == 0 {
            return Ok(()); // root may log in during maintenance.
        }
        let msg = fs::read_to_string(&nologin).unwrap_or_default();
        let msg = msg.trim();
        if msg.is_empty() {
            Err("system is down for maintenance (see /etc/nologin)".to_string())
        } else {
            Err(format!("login refused: {msg}"))
        }
    }

    // ------------------------------------------------------------ helpers

    fn read_passwd(&self) -> Result<Vec<dracaccount::PasswdEntry>, String> {
        let path = self.root.join("etc/passwd");
        let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
        dracaccount::parse_passwd(&text).map_err(|e| format!("account database corrupt: {e}"))
    }

    fn read_shadow(&self) -> Result<Vec<dracaccount::ShadowEntry>, String> {
        let path = self.root.join("etc/shadow");
        let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
        dracaccount::parse_shadow(&text).map_err(|e| format!("account database corrupt: {e}"))
    }
}

/// The `drackey` binary to spawn for the session hook: `DRACKEY_BIN`
/// in tests, `drackey` (PATH lookup) in production. Same pattern as
/// `DRACKEY_ROOT` — a test hook, never set on a live system.
fn drackey_bin() -> String {
    match std::env::var("DRACKEY_BIN") {
        Ok(v) if !v.is_empty() => v,
        _ => "drackey".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracpam-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("etc")).unwrap();
        dir
    }

    /// Fixture root: root/alice/locked/nopass/expired/aged/grace users.
    /// Passwords: root "rootpass99", alice "correct horse battery staple",
    /// expired "expired pass phrase", aged "aged password phrase",
    /// grace "grace password phrase".
    fn fixture_root() -> PathBuf {
        let root = tmp_root();
        let today = today_days();
        let hash = |pw: &str| dracaccount::hash_password(pw).unwrap();
        let passwd = "root:x:0:0:root:/root:/bin/dracsh\nalice:x:1000:1000:Alice:/home/alice:/bin/dracsh\nlocked:x:1001:1001:Locked:/home/locked:/bin/dracsh\nnopass:x:1002:1002:NoPass:/home/nopass:/bin/dracsh\nexpired:x:1003:1003:Expired:/home/expired:/bin/dracsh\naged:x:1004:1004:Aged:/home/aged:/bin/dracsh\ngrace:x:1005:1005:Grace:/home/grace:/bin/dracsh\n";
        let shadow = format!(
            "root:{}:{today}:0:99999:7:::\n\
             alice:{}:{today}:0:99999:7:::\n\
             locked:!:{}:0:99999:7:::\n\
             nopass::{}:0:99999:7:::\n\
             expired:{}:{today}:0:99999:7::{}:\n\
             aged:{}:{}:0:30:7:::\n\
             grace:{}:{}:0:30:7:30::\n",
            hash("rootpass99"),
            hash("correct horse battery staple"),
            today,
            today,
            hash("expired pass phrase"),
            today - 1,
            hash("aged password phrase"),
            today - 100,
            hash("grace password phrase"),
            today - 40,
        );
        let group = "root:x:0:\nalice:x:1000:\n";
        fs::write(root.join("etc/passwd"), passwd).unwrap();
        fs::write(root.join("etc/shadow"), shadow).unwrap();
        fs::write(root.join("etc/group"), group).unwrap();
        fs::write(root.join("etc/dracpam.conf"), DEFAULT_CONFIG).unwrap();
        root
    }

    #[test]
    fn default_config_parses() {
        let cfg = Config::default();
        for svc in ["login", "dracdo", "dracpol", "passwd"] {
            assert!(cfg.stacks.contains_key(svc), "service {svc} missing");
        }
        let auth = cfg.stack("login", Facility::Auth).unwrap();
        assert_eq!(auth.len(), 1);
        assert_eq!(auth[0].control, Control::Required);
        assert_eq!(auth[0].module, ModuleKind::PamUnix);
        let pw = cfg.stack("passwd", Facility::Password).unwrap();
        assert_eq!(pw.len(), 1);
        assert_eq!(pw[0].args, vec![("minlen".to_string(), "8".to_string())]);
        // M4: the login session stack unlocks the vault (optional —
        // a failed unlock must never block a login).
        let sess = cfg.stack("login", Facility::Session).unwrap();
        assert_eq!(sess.len(), 2);
        assert_eq!(sess[1].module, ModuleKind::PamDrackey);
        assert_eq!(sess[1].control, Control::Optional);
        assert!(cfg.stack("nosuchservice", Facility::Auth).is_none());
        // Service known, facility empty → empty stack (succeeds).
        assert_eq!(cfg.stack("passwd", Facility::Session).unwrap().len(), 0);
    }

    #[test]
    fn parse_rejects_malformed() {
        // Too few fields.
        assert!(Config::parse("login auth required\n").is_err());
        // Unknown facility / control / module.
        assert!(Config::parse("login bogus required pam_unix.so\n").is_err());
        assert!(Config::parse("login auth bogus pam_unix.so\n").is_err());
        assert!(Config::parse("login auth required pam_krb5.so\n").is_err());
        // Bad service name.
        assert!(Config::parse("lo gin auth required pam_unix.so\n").is_err());
        assert!(Config::parse("login! auth required pam_unix.so\n").is_err());
        // Bare argument token (must be key=value).
        assert!(Config::parse("login password required pam_unix.so nullok\n").is_err());
        // Unknown argument for pam_unix.
        assert!(Config::parse("login password required pam_unix.so nullok=true\n").is_err());
        // Bad minlen.
        assert!(Config::parse("login password required pam_unix.so minlen=abc\n").is_err());
        assert!(Config::parse("login password required pam_unix.so minlen=0\n").is_err());
        assert!(Config::parse("login password required pam_unix.so minlen=129\n").is_err());
        // Arguments on a module that takes none.
        assert!(Config::parse("login auth required pam_permit.so minlen=8\n").is_err());
        // Comments and blank lines are fine.
        let cfg = Config::parse("# comment\n\nlogin auth required pam_permit.so\n").unwrap();
        assert_eq!(cfg.stack("login", Facility::Auth).unwrap().len(), 1);
    }

    fn stack_cfg(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    #[test]
    fn control_semantics() {
        let root = fixture_root();
        // required deny → fail.
        let pam = Pam::open_with_config(&root, stack_cfg("svc auth required pam_deny.so\n"));
        assert!(pam.authenticate("svc", "alice", "x").is_err());
        // required permit → ok.
        let pam = Pam::open_with_config(&root, stack_cfg("svc auth required pam_permit.so\n"));
        assert!(pam.authenticate("svc", "alice", "x").is_ok());
        // requisite deny returns immediately: a later sufficient
        // permit must NOT rescue it.
        let pam = Pam::open_with_config(
            &root,
            stack_cfg("svc auth requisite pam_deny.so\nsvc auth sufficient pam_permit.so\n"),
        );
        assert!(pam.authenticate("svc", "alice", "x").is_err());
        // sufficient permit short-circuits a later required deny.
        let pam = Pam::open_with_config(
            &root,
            stack_cfg("svc auth sufficient pam_permit.so\nsvc auth required pam_deny.so\n"),
        );
        assert!(pam.authenticate("svc", "alice", "x").is_ok());
        // sufficient permit after a required failure does NOT rescue.
        let pam = Pam::open_with_config(
            &root,
            stack_cfg("svc auth required pam_deny.so\nsvc auth sufficient pam_permit.so\n"),
        );
        assert!(pam.authenticate("svc", "alice", "x").is_err());
        // optional deny is ignored.
        let pam = Pam::open_with_config(&root, stack_cfg("svc auth optional pam_deny.so\n"));
        assert!(pam.authenticate("svc", "alice", "x").is_ok());
        // Unknown service denies (fail closed).
        let pam = Pam::open_with_config(&root, stack_cfg("svc auth required pam_permit.so\n"));
        assert!(pam.authenticate("other", "alice", "x").is_err());
        // Empty stack for a known service succeeds.
        assert!(pam.open_session("svc", "alice").is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pam_unix_auth() {
        let root = fixture_root();
        let pam = Pam::open(&root).unwrap();
        assert!(pam
            .authenticate("login", "alice", "correct horse battery staple")
            .is_ok());
        assert!(pam
            .authenticate("login", "alice", "wrong password")
            .is_err());
        // Locked account: auth fails.
        assert!(pam.authenticate("login", "locked", "anything").is_err());
        // Passwordless account: no nullok in v1.
        assert!(pam.authenticate("login", "nopass", "").is_err());
        assert!(pam.authenticate("login", "nopass", "anything").is_err());
        // Unknown user: fails (no oracle — the caller still prompts).
        assert!(pam.authenticate("login", "ghost", "anything").is_err());
        // Auth does not check expiry (that is the account facility).
        assert!(pam
            .authenticate("login", "expired", "expired pass phrase")
            .is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pam_unix_account() {
        let root = fixture_root();
        let pam = Pam::open(&root).unwrap();
        assert!(pam.acct_mgmt("login", "alice").is_ok());
        assert!(pam.acct_mgmt("login", "root").is_ok());
        assert!(pam.acct_mgmt("login", "locked").is_err());
        assert!(pam.acct_mgmt("login", "expired").is_err());
        assert!(pam.acct_mgmt("login", "aged").is_err());
        // Within the inactive grace period: allowed.
        assert!(pam.acct_mgmt("login", "grace").is_ok());
        assert!(pam.acct_mgmt("login", "ghost").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pam_nologin_blocks_non_root() {
        let root = fixture_root();
        let pam = Pam::open(&root).unwrap();
        assert!(pam.acct_mgmt("login", "alice").is_ok());
        fs::write(root.join("etc/nologin"), "System maintenance.\n").unwrap();
        assert!(pam.acct_mgmt("login", "alice").is_err());
        // Root is exempt.
        assert!(pam.acct_mgmt("login", "root").is_ok());
        fs::remove_file(root.join("etc/nologin")).unwrap();
        assert!(pam.acct_mgmt("login", "alice").is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn change_password_flow() {
        let root = fixture_root();
        let pam = Pam::open(&root).unwrap();
        // Wrong current password → refused.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("wrong password"),
                "brand new password phrase"
            )
            .is_err());
        // Short new password → refused by policy.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("correct horse battery staple"),
                "short"
            )
            .is_err());
        // New password equal to the username → refused.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("correct horse battery staple"),
                "alice"
            )
            .is_err());
        // Good change: old stops working, new works.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("correct horse battery staple"),
                "brand new password phrase"
            )
            .is_ok());
        assert!(pam
            .authenticate("login", "alice", "correct horse battery staple")
            .is_err());
        assert!(pam
            .authenticate("login", "alice", "brand new password phrase")
            .is_ok());
        // Root-style change (no old password proof).
        assert!(pam
            .change_password("passwd", "alice", None, "another fresh password")
            .is_ok());
        assert!(pam
            .authenticate("login", "alice", "another fresh password")
            .is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn change_password_minlen_from_config() {
        let root = fixture_root();
        let cfg = Config::parse(
            "passwd auth required pam_unix.so\npasswd password required pam_unix.so minlen=12\n",
        )
        .unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        // 10 chars < minlen 12 → refused.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("correct horse battery staple"),
                "ten_chars!"
            )
            .is_err());
        // 12 chars → accepted.
        assert!(pam
            .change_password(
                "passwd",
                "alice",
                Some("correct horse battery staple"),
                "twelve_chars"
            )
            .is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn malformed_config_file_fails_closed() {
        let root = tmp_root();
        fs::write(
            root.join("etc/dracpam.conf"),
            "login auth bogus pam_unix.so\n",
        )
        .unwrap();
        assert!(Pam::open(&root).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_config_file_uses_builtin_default() {
        // No dracpam.conf in the root: the built-in default applies.
        let root = fixture_root();
        fs::remove_file(root.join("etc/dracpam.conf")).unwrap();
        let pam = Pam::open(&root).unwrap();
        assert!(pam
            .authenticate("login", "alice", "correct horse battery staple")
            .is_ok());
        assert!(pam.authenticate("nosuchservice", "alice", "x").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pam_drackey_session_hook() {
        // Phase 7 M4: the session module spawns `drackey unlock
        // --login <user>` (password on stdin) on open and `drackey
        // lock --login <user>` on close. A stub binary records its
        // invocations so the hook is proven without a real vault.
        // One test function, one stub, unique service + user, so no
        // other test in this process can cross-talk with it.
        use std::os::unix::fs::PermissionsExt;
        let root = fixture_root();
        let stub_dir = root.join("stub");
        fs::create_dir_all(&stub_dir).unwrap();
        let log = stub_dir.join("calls.log");
        let stub = stub_dir.join("drackey");
        // Exit 1 when stdin is exactly "wrong-password" (the
        // failed-unlock case); otherwise exit 0. The invocation is
        // logged BEFORE the exit check, so failed unlocks are
        // recorded too.
        fs::write(
            &stub,
            format!(
                "#!/bin/sh\nread line\necho \"$* | stdin=$line\" >> {}\nif [ \"$line\" = \"wrong-password\" ]; then exit 1; fi\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("DRACKEY_BIN", &stub);
        let calls = |needle: &str| -> usize {
            // Lines start with the argv ("unlock --login ..." /
            // "lock --login ..."); starts_with, not contains —
            // "lock" is a substring of "unlock".
            fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter(|l| l.starts_with(needle))
                .count()
        };
        // Optional control: a failed unlock must NOT fail the open.
        let cfg = Config::parse("dkey session optional pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam
            .open_session_with_password("dkey", "dkeyalice", "correct horse battery staple")
            .is_ok());
        assert_eq!(calls("unlock --login dkeyalice"), 1);
        assert!(fs::read_to_string(&log)
            .unwrap()
            .contains("stdin=correct horse battery staple"));
        assert!(pam.close_session("dkey", "dkeyalice").is_ok());
        assert_eq!(calls("lock --login dkeyalice"), 1);
        // Required control + failed unlock (stub exits 1 on the
        // wrong password) MUST fail the open — the module reports
        // the truth, the control flag decides.
        let cfg = Config::parse("dkey session required pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam
            .open_session_with_password("dkey", "dkeyalice", "wrong-password")
            .is_err());
        assert_eq!(calls("unlock --login dkeyalice"), 2);
        // Optional control absorbs the same failure.
        let cfg = Config::parse("dkey session optional pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam
            .open_session_with_password("dkey", "dkeyalice", "wrong-password")
            .is_ok());
        // open_session without a password cannot unlock: required
        // control fails, optional absorbs.
        let cfg = Config::parse("dkey session required pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam.open_session("dkey", "dkeyalice").is_err());
        let cfg = Config::parse("dkey session optional pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam.open_session("dkey", "dkeyalice").is_ok());
        // pam_drackey is a no-op outside the session facility.
        let cfg = Config::parse("dkey auth required pam_drackey.so\n").unwrap();
        let pam = Pam::open_with_config(&root, cfg);
        assert!(pam.authenticate("dkey", "dkeyalice", "x").is_ok());
        std::env::remove_var("DRACKEY_BIN");
        fs::remove_dir_all(&root).unwrap();
    }
}
