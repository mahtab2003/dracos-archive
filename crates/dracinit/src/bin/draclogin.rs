//! draclogin — authenticate a user and start their session (Phase 2).
//!
//! Usage: `draclogin <username>` (exec'd by `dracgetty`).
//!
//! Reads `/etc/passwd` and `/etc/shadow` directly (no NSS in Core).
//! Passwords are verified with glibc `crypt(3)` against the shadow hash
//! using a constant-time comparison; the password itself is never logged.
//! Locked accounts (`!`/`*`) are refused. Accounts with an empty password
//! field log in without a prompt — Phase 2 test images create the `drac`
//! user this way; Phase 7 (PAM) replaces this with real policy.
//!
//! On success: `initgroups` + `setgid` + `setuid`, `chdir($HOME)`, set
//! `USER`/`HOME`/`SHELL`/`PATH`, exec the user's shell as a login shell
//! (argv[0] `-<basename>`). Three failed attempts → 5 s delay, exit 1.

use dracinit::passwd::{parse_group, parse_passwd, parse_shadow, supplementary_gids};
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

/// Constant-time string comparison (no early exit on mismatch).
fn constant_time_eq(a: &str, b: &str) -> bool {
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

    let passwd_text = match std::fs::read_to_string("/etc/passwd") {
        Ok(t) => t,
        Err(e) => {
            eprintln!("draclogin: cannot read /etc/passwd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let shadow_text = match std::fs::read_to_string("/etc/shadow") {
        Ok(t) => t,
        Err(e) => {
            eprintln!("draclogin: cannot read /etc/shadow: {e}");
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
    let shadow = match parse_shadow(&shadow_text) {
        Ok(m) => m,
        Err(e) => {
            log.error("draclogin", &format!("{e}"));
            eprintln!("draclogin: account database error — see log");
            return ExitCode::FAILURE;
        }
    };
    let entry = match passwd.get(&user) {
        Some(e) => e.clone(),
        None => {
            // Unknown user: still prompt for a password (once) so an
            // attacker cannot tell whether the account exists, then fail.
            let _ = read_password("Password: ");
            log.warn("draclogin", &format!("login failed: unknown user '{user}'"));
            eprintln!("Login incorrect");
            return ExitCode::FAILURE;
        }
    };
    let shadow_entry = match shadow.get(&user) {
        Some(e) => e.clone(),
        None => {
            log.error(
                "draclogin",
                &format!("no shadow entry for '{user}' — refusing login"),
            );
            eprintln!("Login incorrect");
            return ExitCode::FAILURE;
        }
    };

    // Locked accounts.
    if shadow_entry.hash == "!" || shadow_entry.hash == "*" {
        log.warn(
            "draclogin",
            &format!("login failed: account '{user}' is locked"),
        );
        eprintln!("Login incorrect");
        return ExitCode::FAILURE;
    }

    // Password check. Empty hash = passwordless account (Phase 2 test
    // images only; Phase 7 PAM enforces policy).
    let mut authenticated = shadow_entry.hash.is_empty();
    if !authenticated {
        let mut attempts = 0;
        while attempts < MAX_ATTEMPTS {
            attempts += 1;
            let Some(password) = read_password("Password: ") else {
                break;
            };
            match crypt_password(&password, &shadow_entry.hash) {
                Ok(computed) if constant_time_eq(&computed, &shadow_entry.hash) => {
                    authenticated = true;
                    break;
                }
                Ok(_) => {
                    log.warn(
                        "draclogin",
                        &format!("login failed: wrong password for '{user}' (attempt {attempts}/{MAX_ATTEMPTS})"),
                    );
                    eprintln!("Login incorrect");
                }
                Err(e) => {
                    log.error("draclogin", &format!("crypt(3) failed for '{user}': {e}"));
                    eprintln!("Login incorrect");
                }
            }
        }
    }
    if !authenticated {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return ExitCode::FAILURE;
    }

    log.info(
        "draclogin",
        &format!("login succeeded for '{user}' (uid {})", entry.uid),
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
