//! `dracsession <user>` — session setup for one authenticated user
//! (Phase 11 M4 step 3). Started by dracinit (as root) after the
//! greeter handoff; it is never started by hand without a user, and
//! the unit file's placeholder ExecStart (no user) fails with the
//! usage message instead of starting a session for nobody.
//!
//! 1. Validate the user (loginable, uid >= 1000) and create
//!    `/run/user/<uid>` (0700, owned by the user) — the runtime
//!    directory the graphical session needs (`XDG_RUNTIME_DIR`).
//! 2. If `~/.dracsession` exists and is executable, drop privileges
//!    to the user and exec it as the session command (the desktop
//!    shell replaces this in a later phase).
//! 3. Otherwise print `SESSION-SETUP-OK` and exit 0: the session
//!    setup is complete, there is just no persistent session
//!    command yet.
//!
//! Flags `--root PATH` / `--run-dir PATH` are test overrides only
//! (a fixture root and a scratch runtime dir); on the live system
//! they default to `/` and `/run/user`.
//!
//! Must run as root, except when the target user is already the
//! caller (the host test path): the privilege drop is then a
//! no-op and `initgroups` is skipped, since an unprivileged
//! process cannot change its groups.

use dracinit::session;
use dracinit::sys;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::ExitCode;

fn fail(msg: &str) -> ExitCode {
    eprintln!("dracsession: {msg}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let mut root = PathBuf::from("/");
    let mut run_dir = PathBuf::from("/run/user");
    let mut user: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => root = PathBuf::from(args.next().unwrap_or_default()),
            "--run-dir" => run_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: dracsession [--root PATH] [--run-dir PATH] <user>");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => return fail(&format!("unknown argument {other}")),
            other => {
                if user.is_some() {
                    return fail("dracsession takes exactly one user");
                }
                user = Some(other.to_string());
            }
        }
    }
    let Some(user) = user else {
        return fail("usage: dracsession [--root PATH] [--run-dir PATH] <user>");
    };

    let info = match session::setup_user_runtime(&run_dir, &root, &user) {
        Ok(i) => i,
        Err(e) => return fail(&e),
    };
    println!(
        "SESSION-START user={} uid={} runtime={}",
        info.user,
        info.uid,
        info.runtime_dir.display()
    );

    let Some(cmd) = info.session_command else {
        println!("SESSION-SETUP-OK no session command configured");
        return ExitCode::SUCCESS;
    };

    // Privilege drop (root only): supplementary groups, then gid,
    // then uid — in that order, or the setgid/setuid calls fail
    // for lack of privilege. When already running as the target
    // user (the host test path) the drop is a no-op.
    let euid = sys::do_geteuid();
    if euid == 0 {
        if let Err(e) = sys::do_initgroups(&info.user, info.gid) {
            return fail(&format!("initgroups for {}: {e}", info.user));
        }
        if let Err(e) = sys::do_setgid(info.gid) {
            return fail(&format!("setgid {}: {e}", info.gid));
        }
        if let Err(e) = sys::do_setuid(info.uid) {
            return fail(&format!("setuid {}: {e}", info.uid));
        }
    } else if euid != info.uid {
        return fail("dracsession must run as root (or as the session user)");
    }

    println!("SESSION-EXEC {}", cmd.display());
    let err = std::process::Command::new(&cmd)
        .env("HOME", &info.home)
        .env("USER", &info.user)
        .env("LOGNAME", &info.user)
        .env("XDG_RUNTIME_DIR", &info.runtime_dir)
        .exec();
    // exec() only returns on failure.
    eprintln!("dracsession: cannot exec {}: {err}", cmd.display());
    ExitCode::from(127)
}
