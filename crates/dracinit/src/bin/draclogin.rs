//! draclogin — authenticate a user and start their session (Phase 2,
//! migrated to the dracpam `login` service in Phase 7 M2).
//!
//! Usage: `draclogin <username>` (exec'd by `dracgetty`).
//!
//! Authentication runs through dracpam: the `login` service's auth
//! facility verifies the password (glibc `crypt(3)` against the
//! shadow hash, constant-time compare), the account facility checks
//! locked / expired / `/etc/nologin`, and the session facility opens
//! the session. A missing `/etc/dracpam.conf` falls back to the
//! built-in default stack; a malformed config denies (fail closed).
//! The password itself is never logged. Locked accounts are refused.
//! Accounts with an empty password field CANNOT log in any more —
//! there is no `nullok` in v1 (Phase 2 test images used passwordless
//! accounts; Phase 7 M6 sets a real password for the guest user).
//!
//! On success: `initgroups` + `setgid` + `setuid`, `chdir($HOME)`, set
//! `USER`/`HOME`/`SHELL`/`PATH`, exec the user's shell as a login shell
//! (argv[0] `-<basename>`). Three failed attempts → 5 s delay, exit 1.
//!
//! Every login outcome is written to the audit log (Phase 7 M5):
//! `login.ok` on success, `login.fail` on each failed attempt and
//! each facility refusal — the password itself is never recorded,
//! only the fact. A broken audit log never blocks a login.

use dracaccount::{parse_group, parse_passwd, supplementary_gids};
use dracinit::sys::*;
use draclog::{Level, Logger};
use std::io::Write;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LOG_FILE: &str = "/run/draclog/dracinit.log";
const MAX_ATTEMPTS: u32 = 3;

fn log() -> Logger {
    Logger::open(std::path::Path::new(LOG_FILE), false, Level::Info)
        .unwrap_or_else(|_| Logger::console_only(Level::Info))
}

/// Write one audit event, best-effort: a broken audit log is
/// reported in the ring log and never blocks the login.
fn audit(log: &Logger, actor: &str, event: &str, subject: &str, result: &str, detail: &str) {
    if let Err(e) = draclog::audit::record(actor, event, subject, result, detail) {
        log.warn("draclogin", &format!("audit log failed: {e}"));
    }
}

/// Read one line from stdin with terminal echo disabled (for passwords).
/// Restores the terminal settings afterwards. Returns None on EOF/error.
fn read_password(prompt: &str) -> Option<String> {
    let mut out = std::io::stdout();
    let _ = out.write_all(prompt.as_bytes());
    let _ = out.flush();
    let mut saved = tcget(0).ok();
    if let Some(ref mut t) = saved {
        t.c_lflag &= !ECHO;
        let _ = tcset(0, t);
    }
    let mut line = String::new();
    let result = std::io::stdin().read_line(&mut line).ok().map(|_| line);
    if let Some(t) = saved {
        let _ = tcset(0, &t);
    }
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    result.map(|s| s.trim_end_matches(['\r', '\n']).to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help") | Some("-h") => {
            println!("draclogin {VERSION} — dracOS login");
            println!("Usage: draclogin <username>");
            return ExitCode::SUCCESS;
        }
        Some("--version") | Some("-V") => {
            println!("draclogin {VERSION}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let user = match args.first() {
        Some(u) => u.clone(),
        None => {
            eprintln!("draclogin: usage: draclogin <username>");
            return ExitCode::from(2);
        }
    };
    let log = log();

    // The PAM stack. A malformed /etc/dracpam.conf fails closed:
    // deny every login rather than authenticate without a policy.
    let pam = match dracpam::Pam::system() {
        Ok(p) => p,
        Err(e) => {
            log.error("draclogin", &format!("dracpam unavailable: {e}"));
            eprintln!("draclogin: authentication unavailable — see log");
            return ExitCode::FAILURE;
        }
    };

    let passwd_text = match std::fs::read_to_string("/etc/passwd") {
        Ok(t) => t,
        Err(e) => {
            eprintln!("draclogin: cannot read /etc/passwd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let passwd = match parse_passwd(&passwd_text) {
        Ok(m) => m,
        Err(e) => {
            log.error("draclogin", &format!("{e}"));
            eprintln!("draclogin: account database error — see log");
            return ExitCode::FAILURE;
        }
    };
    let entry = match passwd.iter().find(|e| e.name == user) {
        Some(e) => e.clone(),
        None => {
            // Unknown user: still prompt for a password (once) so an
            // attacker cannot tell whether the account exists, then fail.
            let _ = read_password("Password: ");
            log.warn("draclogin", &format!("login failed: unknown user '{user}'"));
            audit(&log, &user, "login.fail", &user, "fail", "unknown user");
            eprintln!("Login incorrect");
            return ExitCode::FAILURE;
        }
    };

    // Auth facility (dracpam `login` service): pam_unix verifies the
    // password; locked / passwordless accounts fail here. The
    // successful password is kept until the session opens — the
    // session facility's pam_drackey module needs it to unlock the
    // vault at login (M4) — then zeroized.
    let mut authenticated = false;
    let mut attempts = 0;
    let mut authed_password: Option<String> = None;
    while attempts < MAX_ATTEMPTS {
        attempts += 1;
        let Some(mut password) = read_password("Password: ") else {
            break;
        };
        match pam.authenticate("login", &user, &password) {
            Ok(()) => {
                authenticated = true;
                authed_password = Some(password);
                break;
            }
            Err(e) => {
                log.warn(
                    "draclogin",
                    &format!("login failed for '{user}' (attempt {attempts}/{MAX_ATTEMPTS}): {e}"),
                );
                audit(
                    &log,
                    &user,
                    "login.fail",
                    &user,
                    "fail",
                    &format!("attempt {attempts}/{MAX_ATTEMPTS}"),
                );
                dracaccount::sys::zeroize_string(&mut password);
                eprintln!("Login incorrect");
            }
        }
    }
    if !authenticated {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return ExitCode::FAILURE;
    }

    // Account facility: locked / expired / /etc/nologin.
    if let Err(e) = pam.acct_mgmt("login", &user) {
        log.warn(
            "draclogin",
            &format!("login refused for '{user}' by account facility: {e}"),
        );
        audit(&log, &user, "login.fail", &user, "fail", "account facility");
        eprintln!("Login incorrect");
        return ExitCode::FAILURE;
    }

    // Session facility (M4: pam_drackey unlocks the vault at login
    // with the password just authenticated; M5: the outcome is
    // audited below). The password is zeroized right after — it must
    // not survive into the user session.
    let mut password = authed_password.take().unwrap_or_default();
    let session = pam.open_session_with_password("login", &user, &password);
    dracaccount::sys::zeroize_string(&mut password);
    if let Err(e) = session {
        log.warn(
            "draclogin",
            &format!("login refused for '{user}' by session facility: {e}"),
        );
        audit(&log, &user, "login.fail", &user, "fail", "session facility");
        eprintln!("Login incorrect");
        return ExitCode::FAILURE;
    }

    log.info(
        "draclogin",
        &format!("login succeeded for '{user}' (uid {})", entry.uid),
    );
    audit(
        &log,
        &format!("{user}({})", entry.uid),
        "login.ok",
        &user,
        "ok",
        "",
    );

    // Supplementary groups from /etc/group (best effort — failure to read
    // the file only drops extras, never the primary gid).
    let mut gids: Vec<u32> = vec![entry.gid];
    if let Ok(group_text) = std::fs::read_to_string("/etc/group") {
        if let Ok(groups) = parse_group(&group_text) {
            gids.extend(supplementary_gids(&groups, &user));
        }
    }
    if do_setgroups_list(&gids).is_err() {
        log.warn("draclogin", &format!("setgroups failed for '{user}'"));
    }
    if do_setgid(entry.gid).is_err() {
        log.error("draclogin", &format!("setgid failed for '{user}'"));
        return ExitCode::FAILURE;
    }
    if do_setuid(entry.uid).is_err() {
        log.error("draclogin", &format!("setuid failed for '{user}'"));
        return ExitCode::FAILURE;
    }
    let home = if entry.home.is_empty() {
        "/".to_string()
    } else {
        entry.home.clone()
    };
    if do_chdir(&home).is_err() {
        let _ = do_chdir("/");
    }
    let shell = if entry.shell.is_empty() {
        "/bin/sh".to_string()
    } else {
        entry.shell.clone()
    };
    let shell_base = shell.rsplit('/').next().unwrap_or("sh").to_string();
    let argv0 = format!("-{shell_base}");
    let env = vec![
        format!("USER={user}"),
        format!("HOME={home}"),
        format!("SHELL={shell}"),
        "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        "TERM=linux".to_string(),
    ];
    // Drop privileges note: from here on we are the user; exec the shell
    // as a login shell (argv[0] is "-<basename>", no further arguments).
    match do_execve(&shell, &[argv0], &env) {
        Ok(()) => ExitCode::SUCCESS, // unreachable
        Err(e) => {
            eprintln!("draclogin: cannot exec {shell}: {e}");
            ExitCode::FAILURE
        }
    }
}
