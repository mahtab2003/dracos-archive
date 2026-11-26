//! `dracdo` — the privilege-escalation client (Phase 7 M3).
//!
//! Usage: `dracdo [--socket PATH] [-u user] [--] command [args...]`
//!
//! The client resolves `command` to an absolute path (against the
//! fixed safe `PATH` when it has no `/`), connects to the `dracdod`
//! Unix socket, and sends the request together with its own
//! stdin/stdout/stderr (via `SCM_RIGHTS`, so the command's output
//! goes straight to the caller's terminal or pipes). When the
//! matched rule requires authentication the daemon asks for a
//! password; the client reads it from its controlling terminal
//! (echo off) and sends it over the socket. The client then exits
//! with the command's exit status (128 + signal when the command
//! died on a signal, 124 on a rule timeout).
//!
//! The client never decides anything itself: the daemon checks the
//! policy, authenticates the caller by `SO_PEERCRED`, and runs the
//! command. A denial prints only a generic message; the detail is
//! in the daemon's log.

use dracaccount::sys::{read_password_tty, zeroize_string};
use dracdo::sys::*;
use dracdo::{decode_request, encode_password, encode_request, DEFAULT_SOCKET, MAX_AUTH_ATTEMPTS};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() -> ! {
    eprintln!("dracdo {VERSION} — run a command as another user (via dracdod)");
    eprintln!("Usage: dracdo [--socket PATH] [-u user] [--] command [args...]");
    eprintln!("  -u user   target user (default: root)");
    eprintln!("  --socket  dracdod socket (default: {DEFAULT_SOCKET})");
    std::process::exit(2);
}

/// Resolve `command` to an absolute path: already absolute, or
/// looked up in the fixed safe `PATH` (the caller's `PATH` is never
/// trusted — the daemon matches the resolved path against the
/// policy, and the client must send the same path the daemon will
/// execute).
fn resolve_command(cmd: &str) -> Result<String, String> {
    if cmd.is_empty() {
        return Err("empty command".to_string());
    }
    if cmd.contains('\0') {
        return Err("command contains NUL".to_string());
    }
    if cmd.starts_with('/') {
        return Ok(cmd.to_string());
    }
    if cmd.contains('/') {
        return Err(format!(
            "command '{cmd}' is not absolute (relative paths are not allowed)"
        ));
    }
    for dir in dracdo::SAFE_PATH.split(':') {
        let p = format!("{dir}/{cmd}");
        if let Ok(md) = std::fs::metadata(&p) {
            use std::os::unix::fs::PermissionsExt;
            if md.is_file() && md.permissions().mode() & 0o111 != 0 {
                return Ok(p);
            }
        }
    }
    Err(format!("command '{cmd}' not found in the system PATH"))
}

/// The client's stdio fds to hand to the daemon: the real 0/1/2 when
/// open, `/dev/null` for any that is closed.
fn stdio_fds() -> [i32; 3] {
    let mut fds = [0i32; 3];
    for (i, fd) in [0, 1, 2].iter().enumerate() {
        if is_valid_fd(*fd) {
            fds[i] = *fd;
        } else if let Ok(null) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/null")
        {
            use std::os::unix::io::IntoRawFd;
            fds[i] = null.into_raw_fd();
        } else {
            fds[i] = *fd; // Last resort: pass the closed fd through;
                          // the daemon will dup it onto /dev/null.
        }
    }
    fds
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| {
            a.into_string().unwrap_or_else(|_| {
                eprintln!("dracdo: argument is not valid UTF-8");
                std::process::exit(2);
            })
        })
        .collect();
    let mut socket_path = DEFAULT_SOCKET.to_string();
    let mut target = "root".to_string();
    let mut i = 0;
    let mut cmd: Vec<String> = Vec::new();
    while i < argv.len() {
        match argv[i].as_str() {
            "--help" | "-h" => {
                println!("dracdo {VERSION} — run a command as another user (via dracdod)");
                println!("Usage: dracdo [--socket PATH] [-u user] [--] command [args...]");
                return ExitCode::SUCCESS;
            }
            "--version" | "-V" => {
                println!("dracdo {VERSION}");
                return ExitCode::SUCCESS;
            }
            "--socket" => {
                i += 1;
                let Some(p) = argv.get(i) else { usage() };
                socket_path = p.clone();
            }
            "-u" | "--user" => {
                i += 1;
                let Some(u) = argv.get(i) else { usage() };
                if dracaccount::validate_name(u).is_err() {
                    eprintln!("dracdo: bad target user '{u}'");
                    return ExitCode::from(2);
                }
                target = u.clone();
            }
            "--" => {
                cmd = argv[i + 1..].to_vec();
                break;
            }
            a if a.starts_with('-') => {
                eprintln!("dracdo: unknown option '{a}'");
                return ExitCode::from(2);
            }
            _ => {
                cmd = argv[i..].to_vec();
                break;
            }
        }
        i += 1;
    }
    if cmd.is_empty() {
        usage();
    }
    let resolved = match resolve_command(&cmd[0]) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracdo: {e}");
            return ExitCode::from(2);
        }
    };
    let mut full_argv = vec![resolved];
    full_argv.extend_from_slice(&cmd[1..]);

    // The request must be decodable by the daemon — encode it here
    // first so a client-side bug is caught before connecting.
    let request = encode_request(&target, &full_argv);
    if decode_request(&request).is_err() {
        eprintln!("dracdo: internal error: request does not decode");
        return ExitCode::FAILURE;
    }

    let fd = match unix_socket() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dracdo: cannot create socket: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = unix_connect(fd, &socket_path) {
        eprintln!("dracdo: cannot connect to dracdod ({socket_path}): {e}");
        do_close(fd);
        return ExitCode::FAILURE;
    }
    // Ignore SIGPIPE: a dead daemon must be a clean error, not a
    // signal death (same pattern as dracpkg's SIGPIPE reset).
    dracinit::sys::ignore_signal(dracinit::sys::SIGPIPE);

    let stdio = stdio_fds();
    // The request goes out as one length-prefixed frame together
    // with the stdio fds (the daemon reads the frame with
    // read_frame_with_fds, which reassembles split deliveries).
    let mut frame = (request.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&request);
    if let Err(e) = send_with_fds(fd, &frame, &stdio) {
        eprintln!("dracdo: cannot send request: {e}");
        do_close(fd);
        return ExitCode::FAILURE;
    }
    // The daemon now owns duplicates of our stdio; close the
    // /dev/null stand-ins we opened for closed fds (the real 0/1/2
    // stay open — they are ours).
    for (i, f) in stdio.iter().enumerate() {
        if *f != i as i32 {
            do_close(*f);
        }
    }

    let mut attempts: u32 = 0;
    loop {
        let line = match read_line(fd) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("dracdo: lost connection to dracdod: {e}");
                do_close(fd);
                return ExitCode::FAILURE;
            }
        };
        match line.as_str() {
            "NEED_AUTH" => {
                attempts += 1;
                if attempts > MAX_AUTH_ATTEMPTS {
                    eprintln!("dracdo: too many authentication attempts");
                    do_close(fd);
                    return ExitCode::FAILURE;
                }
                let Some(mut password) = read_password_tty("Password: ") else {
                    eprintln!("dracdo: no terminal to read a password from");
                    do_close(fd);
                    return ExitCode::FAILURE;
                };
                let frame = encode_password(&password);
                zeroize_string(&mut password);
                if let Err(e) = write_frame(fd, &frame) {
                    eprintln!("dracdo: cannot send password: {e}");
                    do_close(fd);
                    return ExitCode::FAILURE;
                }
            }
            "AUTH_OK" => {
                // The daemon will follow with GRANTED, then the
                // command's exit status.
            }
            "AUTH_FAIL" => {
                eprintln!("dracdo: authentication failed");
            }
            "GRANTED" => {
                // The command is running; its output is already on
                // our terminal. Wait for the final status line.
            }
            "DENIED" => {
                eprintln!("dracdo: not allowed");
                do_close(fd);
                return ExitCode::FAILURE;
            }
            other if other.starts_with("EXIT ") => {
                let code: u8 = other[5..].parse().unwrap_or(1);
                do_close(fd);
                return ExitCode::from(code);
            }
            other if other.starts_with("SIGNAL ") => {
                let sig: u8 = other[7..].parse().unwrap_or(15);
                do_close(fd);
                return ExitCode::from(128u8.saturating_add(sig));
            }
            "TIMEOUT" => {
                eprintln!("dracdo: command timed out");
                do_close(fd);
                return ExitCode::from(124);
            }
            other => {
                eprintln!("dracdo: unexpected reply from dracdod: {other}");
                do_close(fd);
                return ExitCode::FAILURE;
            }
        }
    }
}
