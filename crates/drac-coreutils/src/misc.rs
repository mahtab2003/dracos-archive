//! Misc applets: env, printenv, sleep, yes, seq, tee.
//!
//! Parity target: busybox 1.36.1 + GNU. `tee -i` ignores SIGINT via
//! the `signal` FFI in `sys.rs`.

use crate::sys;
use crate::{err, io_err, parse_args, read_stdin, write_stdout, EXIT_USAGE};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::process::Command;

// ----------------------------------------------------------------- env ---

pub fn env_cmd(argv: &[String]) -> i32 {
    let mut args = argv;
    let mut ignore_env = false;
    let mut unset: Vec<String> = Vec::new();
    let mut sets: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-i" || a == "--ignore-environment" {
            ignore_env = true;
        } else if a == "-u" || a == "--unset" {
            i += 1;
            let Some(v) = args.get(i) else {
                err("env", "option requires an argument -- 'u'");
                return EXIT_USAGE;
            };
            unset.push(v.clone());
        } else if let Some(v) = a.strip_prefix("--unset=") {
            unset.push(v.to_string());
        } else if a == "--" {
            i += 1;
            break;
        } else if a.starts_with('-') && a.len() > 1 && !a.contains('=') {
            err("env", &format!("invalid option -- '{}'", &a[1..]));
            return EXIT_USAGE;
        } else {
            break;
        }
        i += 1;
    }
    args = &args[i..];
    // VAR=value assignments before the command.
    let mut cmd_start = args.len();
    for (j, a) in args.iter().enumerate() {
        match a.split_once('=') {
            Some((k, v)) if !k.is_empty() && !k.contains(char::is_whitespace) => {
                sets.push((k.to_string(), v.to_string()));
            }
            _ => {
                cmd_start = j;
                break;
            }
        }
    }
    let cmd = &args[cmd_start..];
    if cmd.is_empty() {
        // Print the environment.
        let mut vars: Vec<(String, String)> = if ignore_env {
            Vec::new()
        } else {
            std::env::vars().collect()
        };
        for u in &unset {
            vars.retain(|(k, _)| k != u);
        }
        for (k, v) in &sets {
            if let Some(slot) = vars.iter_mut().find(|(ek, _)| ek == k) {
                slot.1 = v.clone();
            } else {
                vars.push((k.clone(), v.clone()));
            }
        }
        let mut out = String::new();
        for (k, v) in &vars {
            out.push_str(&format!("{k}={v}\n"));
        }
        return if write_stdout(out.as_bytes()).is_err() {
            1
        } else {
            0
        };
    }
    let mut command = Command::new(&cmd[0]);
    command.args(&cmd[1..]);
    if ignore_env {
        command.env_clear();
    }
    for u in &unset {
        command.env_remove(u);
    }
    for (k, v) in &sets {
        command.env(k, v);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            io_err("env", &cmd[0], &e);
            127
        }
    }
}

// ------------------------------------------------------------ printenv ---

pub fn printenv(argv: &[String]) -> i32 {
    let args = match parse_args(argv, "", &[("null", '0')]) {
        Ok(a) => a,
        Err(e) => {
            err("printenv", &e);
            return EXIT_USAGE;
        }
    };
    let nul = args.has('0');
    let mut rc = 0;
    if args.args.is_empty() {
        let mut out = String::new();
        for (k, v) in std::env::vars() {
            out.push_str(&format!("{k}={v}"));
            out.push(if nul { '\0' } else { '\n' });
        }
        if write_stdout(out.as_bytes()).is_err() {
            return 1;
        }
        return 0;
    }
    let mut out = String::new();
    for name in &args.args {
        match std::env::var(name) {
            Ok(v) => {
                out.push_str(&v);
                out.push(if nul { '\0' } else { '\n' });
            }
            Err(_) => rc = 1,
        }
    }
    if write_stdout(out.as_bytes()).is_err() {
        return 1;
    }
    rc
}

// --------------------------------------------------------------- sleep ---

fn parse_duration(s: &str) -> Option<f64> {
    let (num, mult) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1.0),
        Some('m') => (&s[..s.len() - 1], 60.0),
        Some('h') => (&s[..s.len() - 1], 3600.0),
        Some('d') => (&s[..s.len() - 1], 86400.0),
        _ => (s, 1.0),
    };
    num.parse::<f64>().ok().map(|v| v * mult)
}

pub fn sleep_cmd(argv: &[String]) -> i32 {
    if argv.is_empty() {
        err("sleep", "missing operand");
        return EXIT_USAGE;
    }
    let mut total = 0.0f64;
    for a in argv {
        match parse_duration(a) {
            Some(v) if v >= 0.0 => total += v,
            _ => {
                // GNU/busybox sleep exit 1 (not 2) on a bad interval.
                err("sleep", &format!("invalid time interval '{a}'"));
                return 1;
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_secs_f64(total));
    0
}

// ----------------------------------------------------------------- yes ---

pub fn yes(argv: &[String]) -> i32 {
    let line = if argv.is_empty() {
        "y".to_string()
    } else {
        argv.join(" ")
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    loop {
        match writeln!(out, "{line}") {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return 0,
            Err(_) => return 1,
        }
    }
}

// ----------------------------------------------------------------- seq ---

/// Minimal printf-style float formatting for `seq -f`: supports
/// `%[flags][width][.prec]f/e/E/g/G` and `%d/%i`.
fn printf_float(fmt: &str, v: f64) -> Result<String, String> {
    let mut chars = fmt.chars().peekable();
    if chars.next() != Some('%') {
        return Err("format must start with '%'".to_string());
    }
    let mut flags = String::new();
    while matches!(chars.peek(), Some('0' | '-' | '+' | ' ' | '#')) {
        flags.push(chars.next().unwrap());
    }
    let mut width = String::new();
    while matches!(chars.peek(), Some('0'..='9')) {
        width.push(chars.next().unwrap());
    }
    let mut prec: Option<String> = None;
    if chars.peek() == Some(&'.') {
        chars.next();
        let mut p = String::new();
        while matches!(chars.peek(), Some('0'..='9')) {
            p.push(chars.next().unwrap());
        }
        prec = Some(p);
    }
    let conv = chars.next().ok_or("missing conversion in format")?;
    if chars.next().is_some() {
        return Err("trailing characters in format".to_string());
    }
    let body = match conv {
        'f' | 'F' => {
            let p: usize = prec.and_then(|s| s.parse().ok()).unwrap_or(6);
            format!("{v:.p$}", p = p)
        }
        'e' => {
            let p: usize = prec.and_then(|s| s.parse().ok()).unwrap_or(6);
            format!("{v:.p$e}", p = p)
        }
        'E' => {
            let p: usize = prec.and_then(|s| s.parse().ok()).unwrap_or(6);
            format!("{v:.p$E}", p = p)
        }
        'g' | 'G' => {
            let p: usize = prec.and_then(|s| s.parse().ok()).unwrap_or(6);
            // Rust has no %g; emulate: fixed if the exponent is small.
            let e = if v == 0.0 {
                0
            } else {
                v.abs().log10().floor() as i32
            };
            if (-4..p as i32).contains(&e) {
                let decimals = (p as i32 - 1 - e).max(0) as usize;
                let mut s = format!("{v:.decimals$}", decimals = decimals);
                if !flags.contains('#') {
                    while s.contains('.') && s.ends_with('0') {
                        s.pop();
                    }
                    if s.ends_with('.') {
                        s.pop();
                    }
                }
                s
            } else if conv == 'g' {
                format!("{v:.p$e}", p = p.saturating_sub(1))
            } else {
                format!("{v:.p$E}", p = p.saturating_sub(1))
            }
        }
        'd' | 'i' => format!("{}", v as i64),
        _ => return Err(format!("unsupported conversion '%{conv}'")),
    };
    // Apply width / flags.
    let w: usize = width.parse().unwrap_or(0);
    let mut s = body;
    if s.len() < w {
        let pad = w - s.len();
        if flags.contains('-') {
            s.push_str(&" ".repeat(pad));
        } else if flags.contains('0') && !s.starts_with('-') {
            s = format!("{}{}", "0".repeat(pad), s);
        } else if flags.contains('0') && s.starts_with('-') {
            s = format!("-{}{}", "0".repeat(pad), &s[1..]);
        } else {
            s = format!("{}{}", " ".repeat(pad), s);
        }
    }
    if flags.contains('+') && !s.starts_with('-') && !s.starts_with(' ') {
        s = format!("+{s}");
    }
    Ok(s)
}

fn format_num(v: f64, fmt: Option<&str>, width: usize, fixed_decimals: Option<usize>) -> String {
    if let Some(f) = fmt {
        return printf_float(f, v).unwrap_or_else(|_| v.to_string());
    }
    if let Some(d) = fixed_decimals {
        // GNU seq: when any operand has a decimal point, every value
        // is printed with the maximum number of decimal places seen.
        return format!("{v:.d$}", d = d);
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        let s = format!("{}", v as i64);
        if width > s.len() {
            format!("{}{}", "0".repeat(width - s.len()), s)
        } else {
            s
        }
    } else {
        // Trim Rust's default float rendering to match seq's %g style.
        let s = format!("{v}");
        if width > s.len() {
            format!("{}{}", "0".repeat(width - s.len()), s)
        } else {
            s
        }
    }
}

pub fn seq(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "s:f:",
        &[("separator", 's'), ("format", 'f'), ("equal-width", 'w')],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("seq", &e);
            return EXIT_USAGE;
        }
    };
    let sep = args.val('s').unwrap_or("\n").to_string();
    let fmt = args.val('f').map(|s| s.to_string());
    let equal_width = args.has('w');
    let nums: Vec<f64> = match args
        .args
        .iter()
        .map(|s| s.parse::<f64>())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(v) => v,
        Err(_) => {
            err("seq", "invalid floating point argument");
            return EXIT_USAGE;
        }
    };
    let (first, step, last) = match nums.len() {
        1 => (1.0, 1.0, nums[0]),
        2 => (nums[0], 1.0, nums[1]),
        3 => (nums[0], nums[1], nums[2]),
        _ => {
            err("seq", "missing operand");
            return EXIT_USAGE;
        }
    };
    if step == 0.0 {
        err("seq", "invalid Zero increment value");
        return EXIT_USAGE;
    }
    let width = if equal_width {
        let widths = [args.args.first(), args.args.get(1), args.args.get(2)]
            .into_iter()
            .flatten()
            .map(|s| {
                let t = s.trim_start_matches(['-', '+']);
                t.split('.').next().unwrap_or(t).len()
            })
            .max()
            .unwrap_or(0);
        widths
    } else {
        0
    };
    // GNU seq: when any operand has a decimal point, values print with
    // the maximum number of decimal places among the operands.
    let fixed_decimals = {
        let mut max: Option<usize> = None;
        for s in &args.args {
            if let Some(dot) = s.find('.') {
                let d = s.len() - dot - 1;
                max = Some(max.map_or(d, |m: usize| m.max(d)));
            }
        }
        max
    };
    let mut values: Vec<String> = Vec::new();
    let mut v = first;
    let mut guard = 0u64;
    loop {
        let done = if step > 0.0 { v > last } else { v < last };
        if done || guard > 10_000_000 {
            break;
        }
        // Avoid accumulating float error past the endpoint.
        let rounded = if step.fract() == 0.0 && first.fract() == 0.0 {
            (v.round()) as f64
        } else {
            v
        };
        values.push(format_num(rounded, fmt.as_deref(), width, fixed_decimals));
        v += step;
        guard += 1;
    }
    let mut out = values.join(&sep);
    out.push('\n');
    if write_stdout(out.as_bytes()).is_err() {
        1
    } else {
        0
    }
}

// ----------------------------------------------------------------- tee ---

pub fn tee(argv: &[String]) -> i32 {
    let args = match parse_args(argv, "", &[("append", 'a'), ("ignore-interrupts", 'i')]) {
        Ok(a) => a,
        Err(e) => {
            err("tee", &e);
            return EXIT_USAGE;
        }
    };
    if args.has('i') {
        sys::ignore_sigint();
    }
    let append = args.has('a');
    let mut writers: Vec<Box<dyn Write>> = Vec::new();
    let mut rc = 0;
    for name in &args.args {
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .append(append)
            .truncate(!append)
            .open(name);
        match f {
            Ok(f) => writers.push(Box::new(f)),
            Err(e) => rc = io_err("tee", name, &e),
        }
    }
    let data = match read_stdin() {
        Ok(d) => d,
        Err(e) => return io_err("tee", "standard input", &e),
    };
    // Stdout first (GNU writes to all outputs; order is unobservable
    // for files, and stdout errors are reported, not fatal to files).
    let stdout = io::stdout();
    let mut so = stdout.lock();
    if let Err(e) = so.write_all(&data).and_then(|_| so.flush()) {
        if e.kind() != io::ErrorKind::BrokenPipe {
            rc = io_err("tee", "standard output", &e);
        }
    }
    for w in writers.iter_mut() {
        if let Err(e) = w.write_all(&data).and_then(|_| w.flush()) {
            rc = io_err("tee", "output", &e);
        }
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_durations() {
        assert_eq!(parse_duration("5"), Some(5.0));
        assert_eq!(parse_duration("2m"), Some(120.0));
        assert_eq!(parse_duration("1.5h"), Some(5400.0));
        assert_eq!(parse_duration("1d"), Some(86400.0));
        assert_eq!(parse_duration("x"), None);
    }

    #[test]
    fn printf_float_formats() {
        assert_eq!(printf_float("%.2f", 1.234).unwrap(), "1.23");
        assert_eq!(printf_float("%05.1f", 3.25).unwrap(), "003.2");
        assert_eq!(printf_float("%d", 42.0).unwrap(), "42");
        assert!(printf_float("%q", 1.0).is_err());
    }
}
