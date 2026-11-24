//! draclog — read/filter dracOS structured logs.
//!
//! ```text
//! draclog [--file <path>] [--unit <name>] [--level <level>]
//!         [--lines <n>] [--follow]
//! ```
//!
//! Default file: `/run/draclog/dracinit.log`. `--follow` tails the file
//! (polls every 200 ms; Core has no inotify dependency in Phase 2).

use draclog::{read_records, Level, Record};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_FILE: &str = "/run/draclog/dracinit.log";

fn print_help() {
    println!("draclog — dracOS log reader");
    println!();
    println!("USAGE:");
    println!(
        "    draclog [--file <path>] [--unit <name>] [--level <level>] [--lines <n>] [--follow]"
    );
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
