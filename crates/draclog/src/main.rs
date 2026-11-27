//! draclog — read/filter dracOS structured logs.
//!
//! ```text
//! draclog [--file <path>] [--unit <name>] [--level <level>]
//!         [--lines <n>] [--follow]
//! draclog audit verify [--file <path>]
//! draclog audit show [--file <path>] [--event <e>] [--actor <a>] [--lines <n>]
//! draclog audit append --actor <a> --event <e> --subject <s> --result <r> [--detail <d>]
//! ```
//!
//! Default file: `/run/draclog/dracinit.log`. `--follow` tails the file
//! (polls every 200 ms; Core has no inotify dependency in Phase 2).
//! The `audit` subcommands work on the hash-chained audit log
//! (`/var/log/dracaudit.log` by default, `DRAC_AUDIT_LOG` overrides);
//! `audit append` is the shell-level entry point for recording an
//! audit event from scripts and other tools.

use draclog::audit::{append_audit, audit_log_path, read_audit, verify_audit, AuditEntry};
use draclog::{read_records, Level, Record};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod view;

const DEFAULT_FILE: &str = "/run/draclog/dracinit.log";

fn print_help() {
    println!("draclog — dracOS log reader");
    println!();
    println!("USAGE:");
    println!(
        "    draclog [--file <path>] [--unit <name>] [--level <level>] [--lines <n>] [--follow]"
    );
    println!("    draclog audit verify [--file <path>]");
    println!("    draclog audit show [--file <path>] [--event <e>] [--actor <a>] [--lines <n>]");
    println!(
        "    draclog audit append --actor <a> --event <e> --subject <s> --result <r> [--detail <d>]"
    );
    println!("    draclog view [--file <journal>] [--audit-file <path>]");
    println!();
    println!("OPTIONS:");
    println!("    --file <path>    Log file to read (default: {DEFAULT_FILE})");
    println!("    --unit <name>    Only show records from this unit");
    println!(
        "    --level <level>  Only show records at or above this level (DEBUG|INFO|WARN|ERROR)"
    );
    println!("    --lines <n>      Only show the last n matching records");
    println!("    --follow         Keep reading as new records arrive");
    println!("    --help           Print this help");
    println!();
    println!("AUDIT:");
    println!("    The audit log defaults to /var/log/dracaudit.log (DRAC_AUDIT_LOG overrides).");
    println!("    verify replays the hash chain and exits 1 on any break; append records one");
    println!("    event (actor/event/subject/result/detail). Never pass a secret as detail.");
    println!();
    println!("VIEW:");
    println!("    view opens the journal + audit log in one scrollable TUI with the audit");
    println!("    hash-chain status in the header. Needs a terminal; see `draclog view --help`.");
}

struct Opts {
    file: PathBuf,
    unit: Option<String>,
    level: Option<Level>,
    lines: Option<usize>,
    follow: bool,
}

fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut opts = Opts {
        file: PathBuf::from(DEFAULT_FILE),
        unit: None,
        level: None,
        lines: None,
        follow: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            "--file" => {
                i += 1;
                opts.file = PathBuf::from(args.get(i).ok_or("--file needs a value")?);
            }
            "--unit" => {
                i += 1;
                opts.unit = Some(args.get(i).ok_or("--unit needs a value")?.clone());
            }
            "--level" => {
                i += 1;
                let v = args.get(i).ok_or("--level needs a value")?;
                opts.level = Some(Level::parse(v)?);
            }
            "--lines" => {
                i += 1;
                let v = args.get(i).ok_or("--lines needs a value")?;
                opts.lines = Some(v.parse::<usize>().map_err(|_| "--lines needs a number")?);
            }
            "--follow" => opts.follow = true,
            other => return Err(format!("unknown argument '{other}'")),
        }
        i += 1;
    }
    Ok(opts)
}

fn matches(r: &Record, opts: &Opts) -> bool {
    if let Some(unit) = &opts.unit {
        if &r.unit != unit {
            return false;
        }
    }
    if let Some(level) = opts.level {
        if r.level < level {
            return false;
        }
    }
    true
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("audit") {
        return run_audit(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("view") {
        // view is a TUI: it owns its exit code (0 on a clean quit,
        // 1 on a refusal or I/O error) and prints its own help.
        let code = view::run_view(&args[1..]);
        if code == 0 {
            return Ok(());
        }
        return Err("view exited with an error (see above)".to_string());
    }
    let opts = parse_args(&args)?;
    let (records, skipped) = read_records(&opts.file)
        .map_err(|e| format!("cannot read {}: {e}", opts.file.display()))?;
    if skipped > 0 {
        eprintln!("draclog: warning: skipped {skipped} malformed line(s)");
    }
    let matching: Vec<&Record> = records.iter().filter(|r| matches(r, &opts)).collect();
    let show: &[&Record] = match opts.lines {
        Some(n) if matching.len() > n => &matching[matching.len() - n..],
        _ => &matching,
    };
    for r in show {
        println!("{}", r.render());
    }
    if opts.follow {
        follow(&opts)?;
    }
    Ok(())
}

/// Tail the file: remember how many lines have been printed and print new
/// matching records as they appear. Polls every 200 ms; Ctrl-C ends it.
fn follow(opts: &Opts) -> Result<(), String> {
    let mut shown_lines: u64 = count_lines(&opts.file);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let file = match std::fs::File::open(&opts.file) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let reader = BufReader::new(file);
        let mut idx: u64 = 0;
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(_) => break,
            };
            idx += 1;
            if idx <= shown_lines {
                continue;
            }
            if let Ok(r) = Record::parse(&line) {
                if matches(&r, opts) {
                    println!("{}", r.render());
                }
            }
        }
        // The ring file may have been trimmed (line count shrank): reset the
        // cursor rather than re-printing or missing records.
        shown_lines = idx;
    }
}

fn count_lines(path: &Path) -> u64 {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return 0,
    };
    BufReader::new(file).lines().count() as u64
}

// ------------------------------------------------------------ audit ---

/// `draclog audit <verify|show|append> ...`
fn run_audit(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err("draclog audit needs a subcommand: verify, show, or append".to_string());
    };
    match cmd {
        "verify" => {
            let mut i = 1;
            let mut file: Option<PathBuf> = None;
            while i < args.len() {
                match args[i].as_str() {
                    "--file" => {
                        i += 1;
                        file = Some(PathBuf::from(args.get(i).ok_or("--file needs a value")?));
                    }
                    other => return Err(format!("unknown audit verify argument '{other}'")),
                }
                i += 1;
            }
            let file = file.unwrap_or_else(audit_log_path);
            match verify_audit(&file) {
                Ok(n) => {
                    println!("audit chain OK: {n} entries in {}", file.display());
                    Ok(())
                }
                Err(problems) => {
                    for p in &problems {
                        eprintln!("audit verify: {p}");
                    }
                    Err(format!(
                        "audit chain BROKEN: {} problem(s) in {}",
                        problems.len(),
                        file.display()
                    ))
                }
            }
        }
        "show" => {
            let mut i = 1;
            let mut file: Option<PathBuf> = None;
            let mut event: Option<String> = None;
            let mut actor: Option<String> = None;
            let mut lines: Option<usize> = None;
            while i < args.len() {
                match args[i].as_str() {
                    "--file" => {
                        i += 1;
                        file = Some(PathBuf::from(args.get(i).ok_or("--file needs a value")?));
                    }
                    "--event" => {
                        i += 1;
                        event = Some(args.get(i).ok_or("--event needs a value")?.clone());
                    }
                    "--actor" => {
                        i += 1;
                        actor = Some(args.get(i).ok_or("--actor needs a value")?.clone());
                    }
                    "--lines" => {
                        i += 1;
                        let v = args.get(i).ok_or("--lines needs a number")?;
                        lines = Some(v.parse::<usize>().map_err(|_| "--lines needs a number")?);
                    }
                    other => return Err(format!("unknown audit show argument '{other}'")),
                }
                i += 1;
            }
            let file = file.unwrap_or_else(audit_log_path);
            let (entries, skipped) =
                read_audit(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            if skipped > 0 {
                eprintln!("draclog: warning: skipped {skipped} malformed line(s)");
            }
            let matching: Vec<&AuditEntry> = entries
                .iter()
                .filter(|e| {
                    event.as_deref().is_none_or(|ev| e.event == ev)
                        && actor.as_deref().is_none_or(|a| e.actor == a)
                })
                .collect();
            let show: &[&AuditEntry] = match lines {
                Some(n) if matching.len() > n => &matching[matching.len() - n..],
                _ => &matching,
            };
            for e in show {
                println!("{}", e.render());
            }
            Ok(())
        }
        "append" => {
            let mut i = 1;
            let mut actor: Option<String> = None;
            let mut event: Option<String> = None;
            let mut subject: Option<String> = None;
            let mut result: Option<String> = None;
            let mut detail = String::new();
            let mut file: Option<PathBuf> = None;
            while i < args.len() {
                match args[i].as_str() {
                    "--file" => {
                        i += 1;
                        file = Some(PathBuf::from(args.get(i).ok_or("--file needs a value")?));
                    }
                    "--actor" => {
                        i += 1;
                        actor = Some(args.get(i).ok_or("--actor needs a value")?.clone());
                    }
                    "--event" => {
                        i += 1;
                        event = Some(args.get(i).ok_or("--event needs a value")?.clone());
                    }
                    "--subject" => {
                        i += 1;
                        subject = Some(args.get(i).ok_or("--subject needs a value")?.clone());
                    }
                    "--result" => {
                        i += 1;
                        result = Some(args.get(i).ok_or("--result needs a value")?.clone());
                    }
                    "--detail" => {
                        i += 1;
                        detail = args.get(i).ok_or("--detail needs a value")?.clone();
                    }
                    other => return Err(format!("unknown audit append argument '{other}'")),
                }
                i += 1;
            }
            let actor = actor.ok_or("audit append needs --actor")?;
            let event = event.ok_or("audit append needs --event")?;
            let subject = subject.ok_or("audit append needs --subject")?;
            let result = result.ok_or("audit append needs --result")?;
            let file = file.unwrap_or_else(audit_log_path);
            let entry = append_audit(&file, &actor, &event, &subject, &result, &detail)?;
            println!(
                "audit: appended seq {} ({event} {subject} {result})",
                entry.seq
            );
            Ok(())
        }
        other => Err(format!("unknown audit subcommand '{other}'")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("draclog: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Opts {
        Opts {
            file: PathBuf::from("/nonexistent"),
            unit: None,
            level: None,
            lines: None,
            follow: false,
        }
    }

    fn rec(level: Level, unit: &str) -> Record {
        Record {
            timestamp: "2026-11-24T14:52:00.000000Z".into(),
            level,
            unit: unit.into(),
            message: "m".into(),
        }
    }

    #[test]
    fn filter_by_unit_and_level() {
        let mut o = opts();
        o.unit = Some("dracinit".into());
        o.level = Some(Level::Warn);
        assert!(matches(&rec(Level::Error, "dracinit"), &o));
        assert!(!matches(&rec(Level::Info, "dracinit"), &o));
        assert!(!matches(&rec(Level::Error, "dracdev"), &o));
    }

    #[test]
    fn bad_args_rejected() {
        assert!(parse_args(&["--level".into(), "trace".into()]).is_err());
        assert!(parse_args(&["--bogus".into()]).is_err());
        assert!(parse_args(&["--lines".into(), "abc".into()]).is_err());
        let ok = parse_args(&["--unit".into(), "x".into(), "--lines".into(), "5".into()]).unwrap();
        assert_eq!(ok.lines, Some(5));
    }
}
