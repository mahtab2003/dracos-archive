//! `dracbox` CLI: run one command in a minimal sandbox.
//!
//! ```text
//! dracbox [--net=none] [--ro-root] [--mem-mb=N] [--cpu-sec=N]
//!         [--nofile=N] -- <cmd...>
//! ```
//!
//! Exit status is the command's (exit code, or 128+signal); 1 is a
//! dracbox setup failure, 2 is a usage error, 127 is exec failure.
//! Every run is audited best-effort as `dracbox.run` (program name
//! only — never the full argv, which can carry secrets).

use dracbox::{audit_detail, run, Config, Outcome};
use std::process::ExitCode;

const VERSION: &str = "0.1.0";

const USAGE: &str = "\
dracbox {VERSION} — minimal sandbox wrapper (dracOS Phase 7 M6)

usage: dracbox [--net=none] [--ro-root] [--mem-mb=N] [--cpu-sec=N] [--nofile=N] -- <cmd...>

  --net=none   fresh network namespace, no interfaces up (no network)
  --ro-root    bind-remount / read-only inside the sandbox
  --mem-mb=N   RLIMIT_AS in MiB
  --cpu-sec=N  RLIMIT_CPU in seconds
  --nofile=N   RLIMIT_NOFILE

The command runs as inner uid 0 mapped to the invoking user,
in fresh user/mount/PID/IPC/UTS namespaces, under a
default-deny seccomp filter, with PR_SET_NO_NEW_PRIVS.";

fn usage() -> ! {
    eprintln!("{}", USAGE.replace("{VERSION}", VERSION));
    std::process::exit(2);
}

fn print_help() -> ! {
    println!("{}", USAGE.replace("{VERSION}", VERSION));
    std::process::exit(0);
}

fn parse_number(flag: &str, value: &str) -> u64 {
    value.parse::<u64>().unwrap_or_else(|_| {
        eprintln!("dracbox: {flag} needs a non-negative integer, got {value:?}");
        std::process::exit(2);
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracbox {VERSION}");
        return ExitCode::SUCCESS;
    }
    let mut cfg = Config::default();
    let mut i = 0;
    let mut command: Vec<String> = Vec::new();
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            command = args[i + 1..].to_vec();
            break;
        }
        if arg == "--net=none" {
            cfg.net_none = true;
        } else if arg == "--ro-root" {
            cfg.ro_root = true;
        } else if let Some(v) = arg.strip_prefix("--mem-mb=") {
            cfg.mem_mb = parse_number("--mem-mb", v);
        } else if let Some(v) = arg.strip_prefix("--cpu-sec=") {
            cfg.cpu_sec = parse_number("--cpu-sec", v);
        } else if let Some(v) = arg.strip_prefix("--nofile=") {
            cfg.nofile = parse_number("--nofile", v);
        } else if arg.starts_with("--") {
            eprintln!("dracbox: unknown option {arg:?}");
            usage();
        } else {
            // A bare command without `--` is accepted (convenience);
            // everything from here on is the command.
            command = args[i..].to_vec();
            break;
        }
        i += 1;
    }
    if command.is_empty() {
        eprintln!("dracbox: no command given");
        usage();
    }
    cfg.command = command;
    let program = cfg.command[0].clone();
    let detail = audit_detail(&cfg);
    match run(&cfg) {
        Ok(outcome) => {
            let (result, code) = match outcome {
                Outcome::Exited(c) => {
                    if c == 0 {
                        ("ok", 0)
                    } else {
                        ("fail", c)
                    }
                }
                Outcome::Signaled(sig) => ("fail", 128 + sig),
            };
            // Best-effort audit: a broken log never blocks the run.
            let actor = draclog::audit::current_actor();
            if let Err(e) = draclog::audit::record(&actor, "dracbox.run", &program, result, &detail)
            {
                eprintln!("dracbox: audit record failed (best-effort, continuing): {e}");
            }
            ExitCode::from(code as u8)
        }
        Err(e) => {
            eprintln!("dracbox: {e}");
            let actor = draclog::audit::current_actor();
            let _ = draclog::audit::record(&actor, "dracbox.run", &program, "error", &detail);
            ExitCode::from(1)
        }
    }
}
