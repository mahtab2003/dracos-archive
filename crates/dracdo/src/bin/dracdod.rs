//! `dracdod` — the dracdo root daemon (Phase 7 M3).
//!
//! Started by dracinit as a service (`dracdod.service`), running
//! as root, listening on `/run/dracdo.sock` (0600). One handler
//! child per connection: it reads the request (target user + argv,
//! plus the client's stdio fds via `SCM_RIGHTS`), identifies the
//! caller by `SO_PEERCRED`, matches `/etc/dracdo.conf`, and, when
//! the rule requires it, authenticates the caller through the
//! dracpam `dracdo` service (up to 3 attempts). On grant it forks
//! the command as the target user (setgroups/setgid/setuid, scrubbed
//! environment, target's home), waits for it — killing it past the
//! rule's timeout — and reports the exit status back over the
//! socket.
//!
//! The policy file is re-read on SIGHUP; a reload failure switches
//! to deny-all and is logged. A malformed policy at startup refuses
//! to start; a missing policy file starts with deny-all (the M6
//! rootfs installs the default file). The daemon never trusts a
//! client-supplied uid, and it never executes a command no rule
//! matched. Password bytes are zeroized immediately after
//! verification and are never logged.

use dracaccount::sys::zeroize_string;
use dracaccount::{parse_group, parse_passwd, supplementary_gids};
use dracdo::sys::*;
use dracdo::{
    build_env, decode_password, decode_request, Caller, DaemonPaths, Policy, MAX_AUTH_ATTEMPTS,
};
use dracinit::sys as isys;
use draclog::{Level, Logger};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Set by the SIGHUP handler; the accept loop reloads the policy
/// when it sees this.
static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sighup(_sig: i32) {
    RELOAD_REQUESTED.store(true, Ordering::SeqCst);
}

fn open_log(paths: &DaemonPaths) -> Logger {
    Logger::open(&paths.log, false, Level::Info)
        .unwrap_or_else(|_| Logger::console_only(Level::Info))
}

fn load_policy(paths: &DaemonPaths, log: &Logger) -> Result<Policy, String> {
    match std::fs::read_to_string(&paths.config) {
        Ok(text) => Policy::parse(&text).map_err(|e| format!("{}: {e}", paths.config.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            log.warn(
                "dracdod",
                &format!(
                    "policy file {} missing — denying all requests",
                    paths.config.display()
                ),
            );
            Ok(Policy::deny_all())
        }
        Err(e) => Err(format!("cannot read {}: {e}", paths.config.display())),
    }
}

/// Resolve a uid to its caller identity from `<root>/etc/passwd`
/// + `<root>/etc/group` (primary group name first, then
/// supplementary groups).
fn resolve_caller(root: &Path, uid: u32, gid: u32) -> Result<Caller, String> {
    let passwd_text = std::fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read etc/passwd: {e}"))?;
    let passwd =
        parse_passwd(&passwd_text).map_err(|e| format!("account database corrupt: {e}"))?;
    let entry = passwd
        .iter()
        .find(|e| e.uid == uid)
        .ok_or_else(|| format!("no passwd entry for uid {uid}"))?;
    let group_text = std::fs::read_to_string(root.join("etc/group")).unwrap_or_default();
    let groups = parse_group(&group_text).unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    if let Some(g) = groups.iter().find(|g| g.gid == entry.gid) {
        names.push(g.name.clone());
    }
    // Supplementary groups: names of groups listing this user as a
    // member (supplementary_gids gives gids, not names).
    for g in &groups {
        if g.members.iter().any(|m| m == &entry.name) && !names.contains(&g.name) {
            names.push(g.name.clone());
        }
    }
    Ok(Caller {
        name: entry.name.clone(),
        uid,
        gid,
        groups: names,
    })
}

/// Re-read the policy when a SIGHUP arrived since the last check.
/// Audit one dracdo decision, best-effort: a broken audit log is
/// reported in the ring log and never changes the decision. Only
/// the decision points where the caller is known are audited
/// (no-rule deny, authentication failure, grant); malformed
/// requests from unidentified peers are ring-logged only.
fn audit(log: &Logger, actor: &str, event: &str, subject: &str, result: &str, detail: &str) {
    if let Err(e) = draclog::audit::record(actor, event, subject, result, detail) {
        log.warn("dracdod", &format!("audit log failed: {e}"));
    }
}

/// A reload failure fails closed (deny all) and is logged.
fn maybe_reload(paths: &DaemonPaths, log: &Logger, policy: &mut Policy) {
    if !RELOAD_REQUESTED.swap(false, Ordering::SeqCst) {
        return;
    }
    match load_policy(paths, log) {
        Ok(p) => {
            log.info(
                "dracdod",
                &format!("policy reloaded ({} rules)", p.rules.len()),
            );
            *policy = p;
        }
        Err(e) => {
            log.error(
                "dracdod",
                &format!("policy reload failed ({e}) — denying all requests"),
            );
            *policy = Policy::deny_all();
        }
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut root = PathBuf::from("/");
    let mut socket: Option<PathBuf> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--help" | "-h" => {
                println!("dracdod {VERSION} — dracOS privilege escalation daemon");
                println!("Usage: dracdod [--root DIR] [--socket PATH]");
                return ExitCode::SUCCESS;
            }
            "--version" | "-V" => {
                println!("dracdod {VERSION}");
                return ExitCode::SUCCESS;
            }
            "--root" => {
                i += 1;
                let Some(r) = argv.get(i) else {
                    eprintln!("dracdod: --root needs a directory");
                    return ExitCode::from(2);
                };
                root = PathBuf::from(r);
            }
            "--socket" => {
                i += 1;
                let Some(s) = argv.get(i) else {
                    eprintln!("dracdod: --socket needs a path");
                    return ExitCode::from(2);
                };
                socket = Some(PathBuf::from(s));
            }
            other => {
                eprintln!("dracdod: unknown option '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let paths = DaemonPaths::new(&root, socket);
    let log = open_log(&paths);

    // The daemon must run as root: it setuids to the target user.
    if dracaccount::sys::euid() != 0 {
        log.error("dracdod", "refusing to run as non-root");
        eprintln!("dracdod: must run as root");
        return ExitCode::FAILURE;
    }
    // Ignore SIGPIPE everywhere: a client that disconnects
    // mid-reply must not kill the daemon.
    isys::ignore_signal(isys::SIGPIPE);
    // Handler children are auto-reaped; the handler itself resets
    // SIGCHLD to default so it can wait for its exec child.
    isys::ignore_signal(isys::SIGCHLD);
    isys::install_handler(isys::SIGHUP, on_sighup);

    let mut policy = match load_policy(&paths, &log) {
        Ok(p) => p,
        Err(e) => {
            log.error("dracdod", &format!("cannot load policy: {e}"));
            eprintln!("dracdod: cannot load policy: {e}");
            return ExitCode::FAILURE;
        }
    };
    log.info(
        "dracdod",
        &format!(
            "listening on {} ({} rules)",
            paths.socket.display(),
            policy.rules.len()
        ),
    );

    // Socket setup: the parent directory is created (0755) only
    // when it does not exist — an existing directory is NEVER
    // re-permissioned (in production the socket lives in /run,
    // which must stay 0755). The socket itself is 0666: any local
    // user must be able to connect, or dracdo could never run for
    // a non-root caller. The security boundary is NOT the socket
    // mode — it is the policy file plus SO_PEERCRED, the same model
    // as sudo's setuid binary (anyone may invoke it; the daemon
    // decides). A 0600 socket was the first verify run's failure:
    // every non-root client got EACCES on connect.
    if let Some(parent) = paths.socket.parent() {
        if !parent.exists() {
            if std::fs::create_dir_all(parent).is_err() {
                log.error("dracdod", "cannot create socket directory");
                return ExitCode::FAILURE;
            }
            let _ = std::fs::set_permissions(
                parent,
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            );
        }
    }
    do_unlink(&paths.socket.to_string_lossy());
    let listener = match unix_socket() {
        Ok(f) => f,
        Err(e) => {
            log.error("dracdod", &format!("cannot create socket: {e}"));
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = unix_bind(listener, &paths.socket.to_string_lossy()) {
        log.error("dracdod", &format!("cannot bind socket: {e}"));
        do_close(listener);
        return ExitCode::FAILURE;
    }
    if let Err(e) = do_chmod(&paths.socket.to_string_lossy(), 0o666) {
        log.error("dracdod", &format!("cannot chmod socket: {e}"));
        do_close(listener);
        return ExitCode::FAILURE;
    }
    if let Err(e) = unix_listen(listener, 16) {
        log.error("dracdod", &format!("cannot listen: {e}"));
        do_close(listener);
        return ExitCode::FAILURE;
    }

    loop {
        // SIGHUP: re-read the policy. A reload failure fails closed
        // (deny all) and is logged; the daemon keeps running.
        // glibc's signal() installs handlers with SA_RESTART, so a
        // HUP does NOT interrupt accept(): the reload is checked
        // here AND again right after accept returns, before the
        // handler is forked — the request that wakes the daemon
        // after a HUP already uses the new policy.
        maybe_reload(&paths, &log, &mut policy);
        let conn = match unix_accept(listener) {
            Ok(c) => c,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue; // EINTR — re-check the flag.
                }
                log.error("dracdod", &format!("accept failed: {e}"));
                continue;
            }
        };
        maybe_reload(&paths, &log, &mut policy);
        // One handler child per connection; the parent keeps
        // accepting (handler children are auto-reaped via SIG_IGN).
        match isys::do_fork() {
            Ok(0) => {
                // Handler child: its own logger (no shared mutex
                // across the fork), default SIGCHLD so it can wait
                // for the exec child.
                isys::default_signal(isys::SIGCHLD);
                do_close(listener);
                let handler_log = open_log(&paths);
                handle_connection(conn, &paths, &policy, &handler_log);
                do_close(conn);
                isys::do_exit(0);
            }
            Ok(_) => {
                do_close(conn);
            }
            Err(e) => {
                log.error("dracdod", &format!("fork failed: {e}"));
                do_close(conn);
            }
        }
    }
}

/// One connection, start to finish. Runs in the handler child; it
/// must never return into the accept loop (the caller exits after).
fn handle_connection(conn: i32, paths: &DaemonPaths, policy: &Policy, log: &Logger) {
    // A client that connects and never authenticates must not hold
    // this handler forever.
    if let Err(e) = set_recv_timeout(conn, 60) {
        log.warn("dracdod", &format!("cannot set receive timeout: {e}"));
    }
    let (frame, stdio_fds) = match read_frame_with_fds(conn) {
        Ok(r) => r,
        Err(e) => {
            log.warn("dracdod", &format!("cannot read request: {e}"));
            return;
        }
    };
    if stdio_fds.len() != 3 {
        log.warn(
            "dracdod",
            &format!(
                "request carried {} stdio fds, expected 3 — denied",
                stdio_fds.len()
            ),
        );
        let _ = write_line(conn, "DENIED");
        for fd in stdio_fds {
            do_close(fd);
        }
        return;
    }
    let (target, argv) = match decode_request(&frame) {
        Ok(r) => r,
        Err(e) => {
            log.warn("dracdod", &format!("malformed request: {e}"));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
    };
    let command = argv[0].clone();
    let cmd_args: Vec<String> = argv[1..].to_vec();
    if !command.starts_with('/') {
        log.warn(
            "dracdod",
            &format!("request for non-absolute command '{command}' — denied"),
        );
        let _ = write_line(conn, "DENIED");
        for fd in stdio_fds {
            do_close(fd);
        }
        return;
    }

    // The caller's identity comes from the kernel (SO_PEERCRED),
    // never from anything the client sent.
    let cred = match peer_cred(conn) {
        Ok(c) => c,
        Err(e) => {
            log.warn("dracdod", &format!("cannot read peer credentials: {e}"));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
    };
    let caller = match resolve_caller(&paths.root, cred.uid, cred.gid) {
        Ok(c) => c,
        Err(e) => {
            log.warn("dracdod", &format!("unknown caller uid {}: {e}", cred.uid));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
    };

    let Some(rule) = policy.allows(&caller, &target, &command, &cmd_args) else {
        log.warn(
            "dracdod",
            &format!(
                "DENIED {} (uid {}) -> {} {}",
                caller.name,
                caller.uid,
                target,
                argv.join(" ")
            ),
        );
        audit(
            log,
            &format!("{}({})", caller.name, caller.uid),
            "dracdo.deny",
            &target,
            "deny",
            &argv.join(" "),
        );
        let _ = write_line(conn, "DENIED");
        for fd in stdio_fds {
            do_close(fd);
        }
        return;
    };

    // The target account must exist (checked after the rule match
    // so a probe cannot distinguish "no rule" from "no user").
    let passwd_text = match std::fs::read_to_string(paths.root.join("etc/passwd")) {
        Ok(t) => t,
        Err(e) => {
            log.error("dracdod", &format!("cannot read etc/passwd: {e}"));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
    };
    let passwd = match parse_passwd(&passwd_text) {
        Ok(p) => p,
        Err(e) => {
            log.error("dracdod", &format!("account database corrupt: {e}"));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
    };
    let Some(target_entry) = passwd.iter().find(|e| e.name == target).cloned() else {
        log.warn(
            "dracdod",
            &format!("DENIED {} -> unknown target user '{target}'", caller.name),
        );
        let _ = write_line(conn, "DENIED");
        for fd in stdio_fds {
            do_close(fd);
        }
        return;
    };

    // Authentication, when the rule requires it: the client reads
    // the password from its tty and sends it over the socket. The
    // password is verified through the dracpam `dracdo` service and
    // zeroized immediately after — it is never logged.
    if rule.require_auth {
        let pam = match dracpam::Pam::open(&paths.root) {
            Ok(p) => p,
            Err(e) => {
                log.error("dracdod", &format!("dracpam unavailable: {e}"));
                let _ = write_line(conn, "DENIED");
                for fd in stdio_fds {
                    do_close(fd);
                }
                return;
            }
        };
        let mut authenticated = false;
        for _ in 0..MAX_AUTH_ATTEMPTS {
            if write_line(conn, "NEED_AUTH").is_err() {
                for fd in stdio_fds {
                    do_close(fd);
                }
                return;
            }
            let frame = match read_frame(conn) {
                Ok(f) => f,
                Err(e) => {
                    log.warn("dracdod", &format!("cannot read password frame: {e}"));
                    for fd in stdio_fds {
                        do_close(fd);
                    }
                    return;
                }
            };
            let mut password = match decode_password(&frame) {
                Ok(p) => p,
                Err(e) => {
                    log.warn("dracdod", &format!("malformed password frame: {e}"));
                    for fd in stdio_fds {
                        do_close(fd);
                    }
                    return;
                }
            };
            let ok = pam.authenticate("dracdo", &caller.name, &password).is_ok()
                && pam.acct_mgmt("dracdo", &caller.name).is_ok();
            zeroize_string(&mut password);
            if ok {
                authenticated = true;
                break;
            }
            log.warn(
                "dracdod",
                &format!("authentication failed for '{}'", caller.name),
            );
            let _ = write_line(conn, "AUTH_FAIL");
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        if !authenticated {
            log.warn(
                "dracdod",
                &format!(
                    "DENIED {} (uid {}) -> {} {} (authentication failed)",
                    caller.name,
                    caller.uid,
                    target,
                    argv.join(" ")
                ),
            );
            audit(
                log,
                &format!("{}({})", caller.name, caller.uid),
                "dracdo.deny",
                &target,
                "deny",
                "authentication failed",
            );
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds {
                do_close(fd);
            }
            return;
        }
        let _ = write_line(conn, "AUTH_OK");
    }

    log.info(
        "dracdod",
        &format!(
            "GRANTED {} (uid {}) -> {} {}",
            caller.name,
            caller.uid,
            target,
            argv.join(" ")
        ),
    );
    audit(
        log,
        &format!("{}({})", caller.name, caller.uid),
        "dracdo.grant",
        &target,
        "ok",
        &argv.join(" "),
    );
    if write_line(conn, "GRANTED").is_err() {
        for fd in stdio_fds {
            do_close(fd);
        }
        return;
    }

    // Fork the command as the target user. The child dups the
    // passed stdio onto 0/1/2, drops privileges, scrubs the
    // environment, and execs. The handler waits and reports the
    // exit status back over the socket.
    let timeout = rule.timeout_secs;
    match isys::do_fork() {
        Ok(0) => {
            // Exec child: never returns on success.
            for (i, fd) in stdio_fds.iter().enumerate() {
                if *fd != i as i32 {
                    let _ = isys::do_dup2(*fd, i as i32);
                }
            }
            for fd in stdio_fds.iter() {
                if *fd > 2 {
                    isys::do_close(*fd);
                }
            }
            isys::do_close(conn);
            // Groups first (supplementary of the target + primary),
            // then gid, then uid — in that order, or the setuid
            // drops the privilege to do the rest.
            let group_text =
                std::fs::read_to_string(paths.root.join("etc/group")).unwrap_or_default();
            let groups = parse_group(&group_text).unwrap_or_default();
            let mut gids: Vec<u32> = vec![target_entry.gid];
            gids.extend(supplementary_gids(&groups, &target_entry.name));
            if isys::do_setgroups_list(&gids).is_err() {
                let _ = isys::write_all(2, b"dracdo: setgroups failed\n");
                isys::do_exit(127);
            }
            if isys::do_setgid(target_entry.gid).is_err() {
                let _ = isys::write_all(2, b"dracdo: setgid failed\n");
                isys::do_exit(127);
            }
            if isys::do_setuid(target_entry.uid).is_err() {
                let _ = isys::write_all(2, b"dracdo: setuid failed\n");
                isys::do_exit(127);
            }
            let home = if target_entry.home.is_empty() {
                "/".to_string()
            } else {
                target_entry.home.clone()
            };
            if isys::do_chdir(&home).is_err() {
                let _ = isys::do_chdir("/");
            }
            let shell = if target_entry.shell.is_empty() {
                "/bin/sh".to_string()
            } else {
                target_entry.shell.clone()
            };
            let env = build_env(
                &target_entry.name,
                &home,
                &shell,
                &caller.name,
                &std::env::vars().collect::<Vec<_>>(),
            );
            match isys::do_execve(&command, &argv, &env) {
                Ok(()) => isys::do_exit(0), // unreachable
                Err(e) => {
                    let msg = format!("dracdo: cannot exec {command}: {e}\n");
                    let _ = isys::write_all(2, msg.as_bytes());
                    isys::do_exit(127);
                }
            }
        }
        Ok(pid) => {
            for fd in stdio_fds.iter() {
                isys::do_close(*fd);
            }
            // Wait, polling so the rule timeout can kill the child.
            let start = std::time::Instant::now();
            let mut status: Option<i32> = None;
            let mut killed = false;
            loop {
                match waitpid_nonblock(pid) {
                    Ok(Some(s)) => {
                        status = Some(s);
                        break;
                    }
                    Ok(None) => {
                        if timeout > 0 && start.elapsed().as_secs() >= timeout as u64 && !killed {
                            let _ = isys::do_kill(pid, isys::SIGTERM);
                            killed = true;
                            // Grace period: poll so a child that dies
                            // on SIGTERM is reaped immediately instead
                            // of burning the whole 5 s (the old code
                            // slept 5 s unconditionally, so every
                            // timed-out command took timeout + 5 s);
                            // SIGKILL only if it is still alive when
                            // the grace expires.
                            let grace_start = std::time::Instant::now();
                            while grace_start.elapsed().as_secs() < 5 {
                                match waitpid_nonblock(pid) {
                                    Ok(Some(s)) => {
                                        status = Some(s);
                                        break;
                                    }
                                    Ok(None) => {
                                        std::thread::sleep(std::time::Duration::from_millis(100))
                                    }
                                    Err(e) => {
                                        log.error("dracdod", &format!("waitpid failed: {e}"));
                                        break;
                                    }
                                }
                            }
                            if status.is_some() {
                                break;
                            }
                            let _ = isys::do_kill(pid, isys::SIGKILL);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Err(e) => {
                        log.error("dracdod", &format!("waitpid failed: {e}"));
                        break;
                    }
                }
            }
            match status {
                Some(_s) if killed => {
                    let _ = write_line(conn, "TIMEOUT");
                }
                Some(s) if exited(s) => {
                    let _ = write_line(conn, &format!("EXIT {}", exit_code(s)));
                }
                Some(s) if signaled(s) => {
                    let _ = write_line(conn, &format!("SIGNAL {}", term_signal(s)));
                }
                _ => {
                    let _ = write_line(conn, "SIGNAL 15");
                }
            }
        }
        Err(e) => {
            log.error("dracdod", &format!("fork failed: {e}"));
            let _ = write_line(conn, "DENIED");
            for fd in stdio_fds.iter() {
                isys::do_close(*fd);
            }
        }
    }
}
