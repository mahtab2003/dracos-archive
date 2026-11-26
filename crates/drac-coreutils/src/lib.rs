//! drac-coreutils — the dracOS core utilities (Phase 3, M3).
//!
//! A multicall binary: `argv[0]` (or the first argument when invoked as
//! `drac-coreutils`) selects the applet. No external crates; libc entry
//! points used are declared in `sys.rs` (same rule as dracinit/dracsh).
//! Parity target: busybox 1.36.1 applets (the Phase 1/2 reference) and GNU
//! behaviour where they differ; the covered option set per applet is
//! recorded in `docs/PHASE3-DESIGN.md` (M3) and verified by
//! `build/phase3/cross-check-m3a.sh` / `cross-check-m3b.sh`.

pub mod account;
pub mod file;
pub mod grep;
pub mod hash;
pub mod ls;
pub mod misc;
pub mod path;
pub mod sys;
pub mod system;
pub mod text;

use std::collections::HashMap;
use std::io::{self, Read, Write};

/// Exit code for a usage error (unknown option, missing operand, …),
/// matching busybox/GNU convention.
pub const EXIT_USAGE: i32 = 2;

/// A parsed argument vector: clustered short flags, value options,
/// `--long` forms and positionals.
#[derive(Debug, Default)]
pub struct ParsedArgs {
    pub flags: Vec<char>,
    pub values: Vec<(char, String)>,
    pub args: Vec<String>,
}

impl ParsedArgs {
    pub fn has(&self, c: char) -> bool {
        self.flags.contains(&c)
    }
    /// Last value given for a value-option, if any.
    pub fn val(&self, c: char) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(k, _)| *k == c)
            .map(|(_, v)| v.as_str())
    }
    /// All values given for a value-option, in order.
    pub fn vals(&self, c: char) -> Vec<&str> {
        self.values
            .iter()
            .filter(|(k, _)| *k == c)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

/// Parse `argv` (without argv[0]).
///
/// `value_opts` lists short options that take a value (e.g. `"n:c"`).
/// `long_map` maps long names to their short letter, e.g.
/// `[("number", 'n'), ("number-nonblank", 'b')]`; a long option whose
/// short letter is in `value_opts` takes `--opt=val` or `--opt val`.
/// Unknown options, missing values and `--opt=val` on a flag are errors
/// of the form `invalid option -- 'x'`.
pub fn parse_args(
    argv: &[String],
    value_opts: &str,
    long_map: &[(&str, char)],
) -> Result<ParsedArgs, String> {
    let mut out = ParsedArgs::default();
    let mut i = 0;
    let mut no_more = false;
    while i < argv.len() {
        let a = &argv[i];
        if no_more {
            out.args.push(a.clone());
            i += 1;
            continue;
        }
        if a == "--" {
            no_more = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline_val) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let Some((_, short)) = long_map.iter().find(|(n, _)| *n == name) else {
                return Err(format!("unrecognized option '--{name}'"));
            };
            if value_opts.contains(*short) {
                match inline_val {
                    Some(v) => out.values.push((*short, v)),
                    None => {
                        i += 1;
                        let Some(v) = argv.get(i) else {
                            return Err(format!("option '--{name}' requires an argument"));
                        };
                        out.values.push((*short, v.clone()));
                    }
                }
            } else {
                if inline_val.is_some() {
                    return Err(format!("option '--{name}' doesn't allow an argument"));
                }
                out.flags.push(*short);
            }
            i += 1;
            continue;
        }
        if a.len() > 1 && a.starts_with('-') && a != "-" {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < chars.len() {
                let c = chars[j];
                if value_opts.contains(c) {
                    // Attached value (`-n5`) or the rest of the cluster…
                    if j + 1 < chars.len() {
                        let v: String = chars[j + 1..].iter().collect();
                        out.values.push((c, v));
                    } else {
                        i += 1;
                        let Some(v) = argv.get(i) else {
                            return Err(format!("option requires an argument -- '{c}'"));
                        };
                        out.values.push((c, v.clone()));
                    }
                    break;
                }
                if !c.is_ascii_alphanumeric() && c != '?' {
                    return Err(format!("invalid option -- '{c}'"));
                }
                out.flags.push(c);
                j += 1;
            }
            i += 1;
            continue;
        }
        out.args.push(a.clone());
        i += 1;
    }
    Ok(out)
}

/// Print `prog: msg` to stderr.
pub fn err(prog: &str, msg: &str) {
    let _ = writeln!(io::stderr(), "{prog}: {msg}");
}

/// strerror-style text for an OS error: Rust's `io::Error` Display
/// appends " (os error N)", which busybox/GNU never print — strip it
/// so our diagnostics match the reference byte for byte.
pub fn os_error_text(e: &io::Error) -> String {
    let s = e.to_string();
    if let Some(code) = e.raw_os_error() {
        if let Some(stripped) = s.strip_suffix(&format!(" (os error {code})")) {
            return stripped.to_string();
        }
    }
    s
}

/// Print `prog: path: <io error>` to stderr; returns 1.
pub fn io_err(prog: &str, path: &str, e: &io::Error) -> i32 {
    err(prog, &format!("{path}: {}", os_error_text(e)));
    1
}

/// Read all of stdin as bytes.
pub fn read_stdin() -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    io::stdin().lock().read_to_end(&mut buf)?;
    Ok(buf)
}

/// Read a whole file as bytes.
pub fn read_file(path: &str) -> io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Split bytes into lines, keeping each line's trailing `\n` when
/// present. A final line without `\n` is returned as-is.
pub fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, b) in data.iter().enumerate() {
        if *b == b'\n' {
            lines.push(&data[start..=i]);
            start = i + 1;
        }
    }
    if start < data.len() {
        lines.push(&data[start..]);
    }
    lines
}

/// Write `data` to stdout; a broken pipe is a silent success (the
/// reader went away, as in `… | head`), any other write error fails.
pub fn write_stdout(data: &[u8]) -> io::Result<()> {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(data)?;
    lock.flush()
}

/// The applet table: name → entry point (`argv` excludes argv[0]).
pub fn applets() -> HashMap<&'static str, fn(&[String]) -> i32> {
    let mut m: HashMap<&'static str, fn(&[String]) -> i32> = HashMap::new();
    m.insert("cat", file::cat);
    m.insert("cp", file::cp);
    m.insert("mv", file::mv);
    m.insert("rm", file::rm);
    m.insert("mkdir", file::mkdir);
    m.insert("rmdir", file::rmdir);
    m.insert("touch", file::touch);
    m.insert("ln", file::ln);
    m.insert("ls", ls::ls);
    m.insert("head", text::head);
    m.insert("tail", text::tail);
    m.insert("wc", text::wc);
    m.insert("sort", text::sort);
    m.insert("uniq", text::uniq);
    m.insert("cut", text::cut);
    m.insert("tr", text::tr);
    m.insert("grep", grep::grep);
    m.insert("basename", path::basename);
    m.insert("dirname", path::dirname);
    m.insert("env", misc::env_cmd);
    m.insert("printenv", misc::printenv);
    m.insert("sleep", misc::sleep_cmd);
    m.insert("yes", misc::yes);
    m.insert("seq", misc::seq);
    m.insert("tee", misc::tee);
    m.insert("uname", system::uname);
    m.insert("hostname", system::hostname_cmd);
    m.insert("id", system::id);
    m.insert("useradd", account::useradd);
    m.insert("usermod", account::usermod);
    m.insert("userdel", account::userdel);
    m.insert("groupadd", account::groupadd);
    m.insert("groupmod", account::groupmod);
    m.insert("groupdel", account::groupdel);
    m.insert("passwd", account::passwd);
    m.insert("shred", account::shred);
    m.insert("date", system::date);
    m.insert("chmod", system::chmod);
    m.insert("df", system::df);
    m.insert("du", system::du);
    m.insert("free", system::free);
    m.insert("ps", system::ps);
    m.insert("sync", system::sync_cmd);
    m.insert("clear", system::clear);
    m.insert("tty", system::tty);
    m.insert("mktemp", system::mktemp);
    m.insert("readlink", system::readlink);
    m.insert("realpath", system::realpath);
    m.insert("sha256sum", hash::sha256sum);
    m.insert("md5sum", hash::md5sum);
    m
}

/// Dispatch an applet by name. Unknown names print usage and return 2.
pub fn run_applet(name: &str, argv: &[String]) -> i32 {
    match applets().get(name) {
        Some(f) => f(argv),
        None => {
            eprintln!("drac-coreutils: unknown applet '{name}'");
            eprintln!("Run `drac-coreutils --list` for the applet list.");
            EXIT_USAGE
        }
    }
}

/// Sorted applet names, for `--list` / `--help`.
pub fn applet_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = applets().keys().copied().collect();
    names.sort_unstable();
    names
}
