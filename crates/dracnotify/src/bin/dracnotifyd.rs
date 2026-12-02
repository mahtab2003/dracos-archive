//! `dracnotifyd` — the dracOS notification daemon.
//!
//! Listens on a Unix stream socket (default `/run/dracnotify.sock`),
//! appends posted notifications to the on-disk store (default
//! `/var/lib/dracos/notifications/notifications.log`), and answers
//! `LIST` / `DISMISS` / `CLEAR` / `PING` from that store. Prints
//! `DRACNOTIFYD-READY` on stdout once listening.
//!
//! `dracnotifyd --socket PATH --store PATH`

use dracnotify::{run_daemon_with_ready, DEFAULT_SOCKET, DEFAULT_STORE};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

fn fail(msg: &str) -> ExitCode {
    eprintln!("dracnotifyd: {msg}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracnotifyd [--socket PATH] [--store PATH]");
        return ExitCode::SUCCESS;
    }
    let mut socket = PathBuf::from(DEFAULT_SOCKET);
    let mut store = PathBuf::from(DEFAULT_STORE);
    let mut args = argv.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(args.next().unwrap_or_default()),
            "--store" => store = PathBuf::from(args.next().unwrap_or_default()),
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    if socket.as_os_str().is_empty() || store.as_os_str().is_empty() {
        return fail("--socket and --store need a path");
    }
    let socket_display = socket.display().to_string();
    let store_display = store.display().to_string();
    match run_daemon_with_ready(&socket, &store, || {
        println!("DRACNOTIFYD-READY socket={socket_display} store={store_display}");
        let _ = std::io::stdout().flush();
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}
