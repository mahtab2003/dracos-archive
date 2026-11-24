//! dracgetty — terminal login prompt (Phase 2).
//!
//! Usage: `dracgetty <tty>` (e.g. `dracgetty ttyS0`, `dracgetty tty1`).
//!
//! Opens `/dev/<tty>`, makes it the controlling terminal, prints
//! `/etc/issue`, then loops: prompt `dracos login: `, read a username,
//! exec `draclogin <user>`. When the login session ends, the prompt
//! returns. The unit file runs this with `Restart=always`, so a getty
//! that dies is respawned by dracinit.

use dracinit::sys::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::FromRawFd;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LOGIN_BIN: &str = "/sbin/draclogin";

fn print_issue(out: &mut impl Write) {
    let issue =
        std::fs::read_to_string("/etc/issue").unwrap_or_else(|_| "dracOS \\n \\l\n\n".to_string());
    // Minimal escape expansion: \n = hostname, \l = tty name is handled by
    // the caller replacing \l before this point; here keep it simple and
    // expand \n only.
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_string())
        .unwrap_or_else(|_| "dracos".to_string());
    let expanded = issue.replace("\\n", &hostname);
    let _ = out.write_all(expanded.as_bytes());
    let _ = out.flush();
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help") | Some("-h") => {
            println!("dracgetty {VERSION} — dracOS login prompt");
            println!("Usage: dracgetty <tty>   (e.g. dracgetty ttyS0)");
            return ExitCode::SUCCESS;
        }
        Some("--version") | Some("-V") => {
            println!("dracgetty {VERSION}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let tty = match args.first() {
        Some(t) => t.clone(),
        None => {
            eprintln!("dracgetty: usage: dracgetty <tty>");
            return ExitCode::from(2);
        }
    };
    let path = format!("/dev/{tty}");

    // Open the tty, take a new session, make it controlling.
    let fd = match open_rw(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dracgetty: cannot open {path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let _ = do_setsid();
    if let Err(e) = make_controlling_tty(fd) {
        eprintln!("dracgetty: cannot make {path} controlling tty: {e}");
        return ExitCode::FAILURE;
    }
    let _ = do_dup2(fd, 0);
    let _ = do_dup2(fd, 1);
    let _ = do_dup2(fd, 2);
    if fd > 2 {
        do_close(fd);
    }

    // From here stdin/stdout/stderr are the tty.
    let stdin = unsafe { std::fs::File::from_raw_fd(0) };
    let mut reader = BufReader::new(stdin);
    let mut stdout = std::io::stdout();

    print_issue(&mut stdout);
    loop {
        let _ = stdout.write_all(b"dracos login: ");
        let _ = stdout.flush();
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                // EOF (tty closed) — exit so dracinit restarts us.
                return ExitCode::SUCCESS;
            }
            Ok(_) => {}
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
        }
        let user = line.trim().to_string();
        if user.is_empty() {
            continue;
        }
        // Exec the login program; it never returns on success (it execs
        // the shell). On failure it exits and we prompt again.
        match do_fork() {
            Ok(0) => {
                let argv = vec![LOGIN_BIN.to_string(), user.clone()];
                match do_execv(LOGIN_BIN, &argv) {
                    Ok(()) => do_exit(0),
                    Err(e) => {
                        let _ = write_all(
                            2,
                            format!("dracgetty: exec {LOGIN_BIN} failed: {e}\n").as_bytes(),
                        );
                        do_exit(127);
                    }
                }
            }
            Ok(pid) => {
                let _ = wait_for(pid);
            }
            Err(e) => {
                let _ = writeln!(stdout, "dracgetty: fork failed: {e}");
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }
}
