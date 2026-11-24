//! dracdev — dracOS device manager (Phase 2, M2).
//!
//! Runs as a `dracinit` service (`dracdev.service`): coldplug scan at
//! startup, then listens on `NETLINK_KOBJECT_UEVENT` for hotplug events
//! until SIGTERM/SIGINT.
//!
//! Usage:
//!   dracdev [--sys-root PATH] [--dev-root PATH] [--log-path PATH]
//!           [--coldplug-only]
//!
//! Defaults: `--sys-root /sys --dev-root /dev --log-path
//! /run/draclog/dracdev.log`. `--coldplug-only` runs the scan and exits
//! (used by tests and by one-shot invocation).

use dracdev::sys::*;
use dracdev::{coldplug, handle_uevent, parse_uevent, Config};
use draclog::{Level, Logger};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_LOG: &str = "/run/draclog/dracdev.log";

/// Set by the SIGTERM/SIGINT handler: exit the uevent loop cleanly.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: i32) {
    STOP.store(true, Ordering::SeqCst);
}

fn usage() {
    println!("dracdev {VERSION} — dracOS device manager");
    println!(
        "Usage: dracdev [--sys-root PATH] [--dev-root PATH] [--log-path PATH] [--coldplug-only]"
    );
    println!("Defaults: --sys-root /sys --dev-root /dev --log-path {DEFAULT_LOG}");
}

fn main() -> ExitCode {
    let mut cfg = Config::default();
    let mut log_path = PathBuf::from(DEFAULT_LOG);
    let mut coldplug_only = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                usage();
                return ExitCode::SUCCESS;
            }
            "--version" | "-V" => {
                println!("dracdev {VERSION}");
                return ExitCode::SUCCESS;
            }
            "--sys-root" => match args.next() {
                Some(v) => cfg.sys_root = PathBuf::from(v),
                None => {
                    eprintln!("dracdev: --sys-root needs a value");
                    return ExitCode::from(2);
                }
            },
            "--dev-root" => match args.next() {
                Some(v) => cfg.dev_root = PathBuf::from(v),
                None => {
                    eprintln!("dracdev: --dev-root needs a value");
                    return ExitCode::from(2);
                }
            },
            "--log-path" => match args.next() {
                Some(v) => log_path = PathBuf::from(v),
                None => {
                    eprintln!("dracdev: --log-path needs a value");
                    return ExitCode::from(2);
                }
            },
            "--coldplug-only" => coldplug_only = true,
            other => {
                eprintln!("dracdev: unknown argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    // Signals: stop cleanly (log + exit 0) instead of dying mid-mknod.
    install_handler(15, on_stop); // SIGTERM
    install_handler(2, on_stop); // SIGINT

    let log = match Logger::open(&log_path, true, Level::Info) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "dracdev: cannot open {}: {e} — console logging only",
                log_path.display()
            );
            Logger::console_only(Level::Info)
        }
    };
    log.info(
        "dracdev",
        &format!(
            "dracdev {VERSION} starting (sys={}, dev={})",
            cfg.sys_root.display(),
            cfg.dev_root.display()
        ),
    );

    if !Path::new(&cfg.sys_root).join("dev").exists() {
        log.error(
            "dracdev",
            &format!(
                "no {} — is sysfs mounted?",
                cfg.sys_root.join("dev").display()
            ),
        );
        return ExitCode::from(1);
    }

    let stats = coldplug(&cfg, &log);
    if stats.created + stats.present + stats.replaced == 0 && stats.errors > 0 {
        log.error("dracdev", "coldplug found no usable devices — exiting");
        return ExitCode::from(1);
    }
    if coldplug_only {
        log.info("dracdev", "coldplug-only mode — exiting");
        return ExitCode::SUCCESS;
    }

    let fd = match open_uevent_socket() {
        Ok(fd) => fd,
        Err(e) => {
            log.error("dracdev", &format!("cannot open uevent socket: {e}"));
            return ExitCode::from(1);
        }
    };
    log.info("dracdev", "listening for kernel uevents");

    // 64 KiB: uevent datagrams are small (~1–2 KiB); a full buffer means a
    // truncated event, which is logged rather than silently acted on.
    let mut buf = vec![0u8; 65536];
    loop {
        if STOP.load(Ordering::SeqCst) {
            log.info("dracdev", "shutdown signal received — stopping");
            break;
        }
        let ready = match poll_readable(fd, 500) {
            Ok(r) => r,
            Err(e) => {
                log.error("dracdev", &format!("poll failed: {e} — stopping"));
                do_close(fd);
                return ExitCode::from(1);
            }
        };
        if !ready {
            continue;
        }
        match recv_uevent(fd, &mut buf) {
            Ok(n) => {
                if n == buf.len() {
                    log.warn(
                        "dracdev",
                        "uevent datagram filled the buffer — possibly truncated",
                    );
                }
                match parse_uevent(&buf[..n]) {
                    Ok(ue) => handle_uevent(&cfg, &ue, &log),
                    Err(e) => log.warn("dracdev", &format!("ignoring malformed uevent: {e}")),
                }
            }
            Err(e) => {
                log.error("dracdev", &format!("recvfrom failed: {e} — stopping"));
                do_close(fd);
                return ExitCode::from(1);
            }
        }
    }
    do_close(fd);
    ExitCode::SUCCESS
}
