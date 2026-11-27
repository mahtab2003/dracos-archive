//! dracgetty — terminal login prompt (Phase 2).
//!
//! Usage: `dracgetty <tty>` (e.g. `dracgetty ttyS0`, `dracgetty tty1`).
//!
//! Opens `/dev/<tty>`, makes it the controlling terminal, prints
//! `/etc/issue`, then loops: prompt `dracos login: `, read a username,
//! exec `draclogin <user>`. When the login session ends, the prompt
//! returns. The unit file runs this with `Restart=always`, so a getty
//! that dies is respawned by dracinit.
//!
//! `--exec` mode (Phase 9 M5, live media only): `dracgetty <tty>
//! --exec PROGRAM [ARGS...]` skips the login prompt and execs the
//! program directly as root on the tty. This is how the live target
//! runs a root shell on tty1 (until the M6 installer TUI replaces it)
//! and the rescue shell on tty2, and how the M6 live target will run
//! `dracinstall tui`. It must NEVER be used by a multi-user.target
//! unit: it bypasses login entirely, so it is only safe on the live
//! image, where the whole system is already a root shell by design.

use dracinit::sys::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::FromRawFd;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LOGIN_BIN: &str = "/sbin/draclogin";

/// Parsed `dracgetty` arguments: the tty to open, and the optional
/// `--exec` program (with its arguments) to run instead of the login
/// prompt.
struct GettyArgs {
    tty: String,
    exec: Option<Vec<String>>,
}

/// Parse the arguments after the program name. `--help`/`--version`
/// are handled by the caller before this runs. Errors are plain
/// strings (usage errors, exit 2).
fn parse_args(args: &[String]) -> Result<GettyArgs, String> {
    let tty = match args.first() {
        Some(t) if !t.starts_with('-') => t.clone(),
        Some(t) => {
            return Err(format!(
                "dracgetty: unexpected argument '{t}' (want a tty first)"
            ));
        }
        None => return Err("dracgetty: usage: dracgetty <tty> [--exec PROGRAM [ARGS...]]".into()),
    };
    let rest = &args[1..];
    match rest {
        [] => Ok(GettyArgs { tty, exec: None }),
        [flag, prog @ ..] if flag == "--exec" => {
            if prog.is_empty() {
                return Err("dracgetty: --exec needs a PROGRAM".into());
            }
            Ok(GettyArgs {
                tty,
                exec: Some(prog.to_vec()),
            })
        }
        [other, ..] => Err(format!("dracgetty: unknown argument '{other}'")),
    }
}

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
            println!("       dracgetty <tty> --exec PROGRAM [ARGS...]   (live media only: run PROGRAM as root, no login)");
            return ExitCode::SUCCESS;
        }
        Some("--version") | Some("-V") => {
            println!("dracgetty {VERSION}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let tty = parsed.tty;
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

    // --exec mode: run the program directly as root on this tty
    // (live media only — see the header comment). The process
    // becomes the program; when it exits, dracinit restarts the
    // service (Restart=always), exactly like a getty that dies.
    if let Some(prog) = parsed.exec {
        let argv = prog;
        match do_execv(&argv[0], &argv) {
            Ok(()) => do_exit(0),
            Err(e) => {
                let _ = write_all(
                    2,
                    format!("dracgetty: exec {} failed: {e}\n", argv[0]).as_bytes(),
                );
                return ExitCode::from(127);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tty_only_is_login_mode() {
        let p = parse_args(&args(&["tty1"])).unwrap();
        assert_eq!(p.tty, "tty1");
        assert!(p.exec.is_none());
    }

    #[test]
    fn exec_mode_keeps_program_and_args() {
        let p = parse_args(&args(&["tty1", "--exec", "/bin/dracsh"])).unwrap();
        assert_eq!(p.tty, "tty1");
        assert_eq!(p.exec.unwrap(), vec!["/bin/dracsh".to_string()]);
        let p = parse_args(&args(&["tty1", "--exec", "/usr/bin/dracinstall", "tui"])).unwrap();
        assert_eq!(
            p.exec.unwrap(),
            vec!["/usr/bin/dracinstall".to_string(), "tui".to_string()]
        );
    }

    #[test]
    fn no_args_is_an_error() {
        assert!(parse_args(&args(&[])).is_err());
    }

    #[test]
    fn exec_without_a_program_is_an_error() {
        assert!(parse_args(&args(&["tty1", "--exec"])).is_err());
    }

    #[test]
    fn unknown_argument_is_an_error() {
        assert!(parse_args(&args(&["tty1", "--bogus"])).is_err());
        // A flag in place of the tty is not a tty.
        assert!(parse_args(&args(&["--exec", "/bin/dracsh"])).is_err());
    }
}
