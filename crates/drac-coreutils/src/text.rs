//! Text applets: head, tail, wc, sort, uniq, cut, tr.
//!
//! Parity target: busybox 1.36.1 applets (+ GNU where they differ).
//! Covered options are listed in `docs/PHASE3-DESIGN.md` (M3a).

use crate::{
    err, io_err, parse_args, read_file, read_stdin, split_lines, write_stdout, EXIT_USAGE,
};
use std::fs;
use std::io::{self, Write};

// ---------------------------------------------------------------- head ---

fn head_tail_source(name: &str) -> io::Result<Vec<u8>> {
    if name == "-" {
        read_stdin()
    } else {
        read_file(name)
    }
}

/// Print `==> name <==` headers the way head/tail do for several files.
fn print_header(out: &mut impl Write, name: &str, first: bool) -> io::Result<()> {
    if !first {
        out.write_all(b"\n")?;
    }
    writeln!(out, "==> {name} <==")
}

/// Parse a head/tail `-n` value: `N`, `-N` (all but last N, head only),
/// `+N` (from line N, tail only).
fn parse_count(s: &str) -> Option<(i64, bool)> {
    // Returns (count, from_start).
    if let Some(rest) = s.strip_prefix('+') {
        Some((rest.parse::<i64>().ok()?, true))
    } else {
        Some((s.parse::<i64>().ok()?, false))
    }
}

pub fn head(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "n:c:",
        &[
            ("lines", 'n'),
            ("bytes", 'c'),
            ("quiet", 'q'),
            ("verbose", 'v'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("head", &e);
            return EXIT_USAGE;
        }
    };
    let quiet = args.has('q');
    let verbose = args.has('v');
    let bytes = args.val('c').map(|s| s.to_string());
    let lines = args.val('n').map(|s| s.to_string());
    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let multi = files.len() > 1;
    let mut rc = 0;
    for (i, name) in files.iter().enumerate() {
        let data = match head_tail_source(name) {
            Ok(d) => d,
            Err(e) => {
                rc = io_err("head", name, &e);
                continue;
            }
        };
        let mut out = io::stdout().lock();
        if (multi && !quiet) || verbose {
            if print_header(&mut out, name, i == 0).is_err() {
                return 1;
            }
        }
        let chunk: &[u8] = if let Some(c) = &bytes {
            let n: usize = match c.parse() {
                Ok(n) => n,
                Err(_) => {
                    err("head", &format!("invalid number of bytes: '{c}'"));
                    return EXIT_USAGE;
                }
            };
            &data[..data.len().min(n)]
        } else {
            let n = match lines.as_deref().map(parse_count) {
                Some(Some((n, _))) => n,
                Some(None) => {
                    err(
                        "head",
                        &format!("invalid number of lines: '{}'", lines.unwrap()),
                    );
                    return EXIT_USAGE;
                }
                None => 10,
            };
            let lines = split_lines(&data);
            if n >= 0 {
                let take = (n as usize).min(lines.len());
                let end = lines[..take].iter().map(|l| l.len()).sum();
                &data[..end]
            } else {
                // All but the last |n| lines.
                let skip = (-n) as usize;
                let keep = lines.len().saturating_sub(skip);
                let end = lines[..keep].iter().map(|l| l.len()).sum();
                &data[..end]
            }
        };
        if write_stdout(chunk).is_err() {
            return 1;
        }
    }
    rc
}

// ---------------------------------------------------------------- tail ---

pub fn tail(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "n:c:",
        &[
            ("lines", 'n'),
            ("bytes", 'c'),
            ("quiet", 'q'),
            ("verbose", 'v'),
            ("follow", 'f'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("tail", &e);
            return EXIT_USAGE;
        }
    };
    let quiet = args.has('q');
    let verbose = args.has('v');
    let follow = args.has('f');
    let bytes = args.val('c').map(|s| s.to_string());
    let lines = args.val('n').map(|s| s.to_string());
    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let multi = files.len() > 1;
    let mut rc = 0;
    for (i, name) in files.iter().enumerate() {
        let data = match head_tail_source(name) {
            Ok(d) => d,
            Err(e) => {
                rc = io_err("tail", name, &e);
                continue;
            }
        };
        let mut out = io::stdout().lock();
        if (multi && !quiet) || verbose {
            if print_header(&mut out, name, i == 0).is_err() {
                return 1;
            }
        }
        let chunk: &[u8] = if let Some(c) = &bytes {
            let n: usize = match c.parse() {
                Ok(n) => n,
                Err(_) => {
                    err("tail", &format!("invalid number of bytes: '{c}'"));
                    return EXIT_USAGE;
                }
            };
            let start = data.len().saturating_sub(n);
            &data[start..]
        } else {
            let (n, from_start) = match lines.as_deref().map(parse_count) {
                Some(Some(v)) => v,
                Some(None) => {
                    err(
                        "tail",
                        &format!("invalid number of lines: '{}'", lines.unwrap()),
                    );
                    return EXIT_USAGE;
                }
                None => (10, false),
            };
            let ls = split_lines(&data);
            if from_start {
                // +N: from line N (1-based) to the end.
                let start = ((n - 1).max(0) as usize).min(ls.len());
                let off: usize = ls[..start].iter().map(|l| l.len()).sum();
                &data[off..]
            } else if n >= 0 {
                let skip = ls.len().saturating_sub(n as usize);
                let off: usize = ls[..skip].iter().map(|l| l.len()).sum();
                &data[off..]
            } else {
                // -N as a count is the same as N for tail.
                let skip = ls.len().saturating_sub((-n) as usize);
                let off: usize = ls[..skip].iter().map(|l| l.len()).sum();
                &data[off..]
            }
        };
        if write_stdout(chunk).is_err() {
            return 1;
        }
        if follow && name != "-" {
            // Follow by polling: print appended bytes once a second.
            let mut pos = match fs::metadata(name) {
                Ok(m) => m.len(),
                Err(_) => data.len() as u64,
            };
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                match fs::read(name) {
                    Ok(d) => {
                        if (d.len() as u64) < pos {
                            pos = 0; // truncated: re-read from the start
                        }
                        if (d.len() as u64) > pos {
                            if write_stdout(&d[pos as usize..]).is_err() {
                                return 1;
                            }
                            pos = d.len() as u64;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
    rc
}

// ------------------------------------------------------------------ wc ---

struct WcCounts {
    lines: u64,
    words: u64,
    bytes: u64,
    chars: u64,
    max_line: u64,
}

fn wc_count(data: &[u8]) -> WcCounts {
    let mut c = WcCounts {
        lines: 0,
        words: 0,
        bytes: data.len() as u64,
        chars: 0,
        max_line: 0,
    };
    let mut in_word = false;
    let mut line_len: u64 = 0;
    for &b in data {
        if b == b'\n' {
            c.lines += 1;
            c.max_line = c.max_line.max(line_len);
            line_len = 0;
        } else {
            line_len += 1;
        }
        let ws = matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
        if ws {
            in_word = false;
        } else if !in_word {
            in_word = true;
            c.words += 1;
        }
    }
    c.max_line = c.max_line.max(line_len);
    // Chars: count UTF-8 code points; invalid bytes count as one each.
    c.chars = String::from_utf8_lossy(data).chars().count() as u64;
    c
}

pub fn wc(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("lines", 'l'),
            ("words", 'w'),
            ("bytes", 'c'),
            ("chars", 'm'),
            ("max-line-length", 'L'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("wc", &e);
            return EXIT_USAGE;
        }
    };
    let show_lines = args.has('l');
    let show_words = args.has('w');
    let show_bytes = args.has('c');
    let show_chars = args.has('m');
    let show_max = args.has('L');
    let any = show_lines || show_words || show_bytes || show_chars || show_max;
    let show_lines = show_lines || !any;
    let show_words = show_words || !any;
    let show_bytes = show_bytes || !any;

    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let mut total = WcCounts {
        lines: 0,
        words: 0,
        bytes: 0,
        chars: 0,
        max_line: 0,
    };
    let mut rc = 0;
    let mut out = String::new();
    for name in &files {
        let data = match head_tail_source(name) {
            Ok(d) => d,
            Err(e) => {
                rc = io_err("wc", name, &e);
                continue;
            }
        };
        let c = wc_count(&data);
        total.lines += c.lines;
        total.words += c.words;
        total.bytes += c.bytes;
        total.chars += c.chars;
        total.max_line = total.max_line.max(c.max_line);
        let mut cols: Vec<String> = Vec::new();
        if show_lines {
            cols.push(format!("{:>7}", c.lines));
        }
        if show_words {
            cols.push(format!("{:>7}", c.words));
        }
        if show_bytes {
            cols.push(format!("{:>7}", c.bytes));
        }
        if show_chars {
            cols.push(format!("{:>7}", c.chars));
        }
        if show_max {
            cols.push(format!("{:>7}", c.max_line));
        }
        if name != "-" {
            cols.push(format!(" {name}"));
            out.push_str(&cols.join(""));
            out.push('\n');
        } else {
            out.push_str(&cols.join(""));
            out.push('\n');
        }
    }
    if files.len() > 1 {
        let mut cols: Vec<String> = Vec::new();
        if show_lines {
            cols.push(format!("{:>7}", total.lines));
        }
        if show_words {
            cols.push(format!("{:>7}", total.words));
        }
        if show_bytes {
            cols.push(format!("{:>7}", total.bytes));
        }
        if show_chars {
            cols.push(format!("{:>7}", total.chars));
        }
        if show_max {
            cols.push(format!("{:>7}", total.max_line));
        }
        cols.push(" total".to_string());
        out.push_str(&cols.join(""));
        out.push('\n');
    }
    if write_stdout(out.as_bytes()).is_err() {
        return 1;
    }
    rc
}

// ---------------------------------------------------------------- sort ---

/// One `-k` key spec: 1-based start field, optional end field, plus
/// per-key option letters (`n` numeric, `f` fold case, `r` reverse),
/// e.g. `2n`, `2,3`, `1f,2r`.
#[derive(Debug, Clone, Copy)]
struct KeySpec {
    start: usize,
    end: Option<usize>,
    numeric: bool,
    fold: bool,
    reverse: bool,
}

/// Parse one field number with optional trailing option letters.
fn parse_key_field(s: &str) -> Option<(usize, bool, bool, bool)> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let num: usize = digits.parse().ok()?;
    if num == 0 {
        return None;
    }
    let mut numeric = false;
    let mut fold = false;
    let mut reverse = false;
    for c in s[digits.len()..].chars() {
        match c {
            'n' => numeric = true,
            'f' => fold = true,
            'r' => reverse = true,
            _ => return None,
        }
    }
    Some((num, numeric, fold, reverse))
}

fn parse_key_spec(s: &str) -> Option<KeySpec> {
    let (a, b) = match s.split_once(',') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let (start, numeric, fold, reverse) = parse_key_field(a)?;
    let end = match b {
        Some(b) => {
            let (e, _, _, _) = parse_key_field(b)?;
            Some(e)
        }
        None => None,
    };
    Some(KeySpec {
        start,
        end,
        numeric,
        fold,
        reverse,
    })
}

/// Split a line into fields: by `sep` when given, else runs of blanks.
fn split_fields<'a>(line: &'a [u8], sep: Option<u8>) -> Vec<&'a [u8]> {
    match sep {
        Some(s) => line.split(|&b| b == s).collect(),
        None => line
            .split(|&b| matches!(b, b' ' | b'\t'))
            .filter(|f| !f.is_empty())
            .collect(),
    }
}

/// Extract the key bytes for `spec` from a line (without its newline).
fn key_bytes<'a>(line: &'a [u8], spec: Option<KeySpec>, sep: Option<u8>) -> &'a [u8] {
    let Some(spec) = spec else {
        return line;
    };
    let fields = split_fields(line, sep);
    let start = spec.start.saturating_sub(1);
    if start >= fields.len() {
        return b"";
    }
    let end = spec
        .end
        .map(|e| e.min(fields.len()))
        .unwrap_or(fields.len());
    if end <= start {
        return fields[start];
    }
    // Join the spanned fields with the separator for comparison.
    // (Fields are contiguous slices of `line`; find their span.)
    let first = fields[start].as_ptr() as usize - line.as_ptr() as usize;
    let last = fields[end - 1];
    let last_off = last.as_ptr() as usize - line.as_ptr() as usize + last.len();
    &line[first..last_off]
}

/// Parse a leading number the way sort -n does: optional blanks, sign,
/// digits, optional fraction.
fn parse_leading_number(b: &[u8]) -> f64 {
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let start = i;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        i += 1;
    }
    let mut seen_digit = false;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        seen_digit = true;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            seen_digit = true;
        }
    }
    if !seen_digit {
        return 0.0;
    }
    std::str::from_utf8(&b[start..i])
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn fold_case(b: &[u8]) -> Vec<u8> {
    b.iter().map(|c| c.to_ascii_lowercase()).collect()
}

/// A line without its trailing newline.
fn strip_nl(l: &[u8]) -> &[u8] {
    if l.ends_with(b"\n") {
        &l[..l.len() - 1]
    } else {
        l
    }
}

pub fn sort(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "t:k:o:",
        &[
            ("reverse", 'r'),
            ("numeric-sort", 'n'),
            ("unique", 'u'),
            ("ignore-case", 'f'),
            ("field-separator", 't'),
            ("key", 'k'),
            ("output", 'o'),
            ("check", 'c'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("sort", &e);
            return EXIT_USAGE;
        }
    };
    let reverse = args.has('r');
    let numeric = args.has('n');
    let unique = args.has('u');
    let ignore_case = args.has('f');
    let check = args.has('c');
    let sep: Option<u8> = args.val('t').and_then(|s| s.as_bytes().first().copied());
    let key = match args.val('k') {
        Some(s) => match parse_key_spec(s) {
            Some(k) => Some(k),
            None => {
                err("sort", &format!("invalid key spec '{s}'"));
                return EXIT_USAGE;
            }
        },
        None => None,
    };
    let output = args.val('o').map(|s| s.to_string());
    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let mut all_lines: Vec<Vec<u8>> = Vec::new();
    let mut rc = 0;
    for name in &files {
        let data = match head_tail_source(name) {
            Ok(d) => d,
            Err(e) => {
                rc = io_err("sort", name, &e);
                continue;
            }
        };
        for line in split_lines(&data) {
            all_lines.push(line.to_vec());
        }
    }
    let cmp_line = |a: &[u8], b: &[u8]| -> std::cmp::Ordering {
        let (a, b) = (strip_nl(a), strip_nl(b));
        let (ka, kb) = (key_bytes(a, key, sep), key_bytes(b, key, sep));
        let key_numeric = numeric || key.is_some_and(|k| k.numeric);
        let key_fold = ignore_case || key.is_some_and(|k| k.fold);
        let mut ord = if key_numeric {
            parse_leading_number(ka)
                .partial_cmp(&parse_leading_number(kb))
                .unwrap_or(std::cmp::Ordering::Equal)
        } else if key_fold {
            fold_case(ka).cmp(&fold_case(kb))
        } else {
            ka.cmp(kb)
        };
        if key.is_some_and(|k| k.reverse) {
            ord = ord.reverse();
        }
        let ord = if ord == std::cmp::Ordering::Equal && key.is_some() {
            // Last-resort comparison: the whole line.
            if key_fold {
                fold_case(a).cmp(&fold_case(b))
            } else {
                a.cmp(b)
            }
        } else {
            ord
        };
        if reverse {
            ord.reverse()
        } else {
            ord
        }
    };
    if check {
        for w in all_lines.windows(2) {
            if cmp_line(&w[0], &w[1]) == std::cmp::Ordering::Greater {
                let line = String::from_utf8_lossy(&w[1]);
                err(
                    "sort",
                    &format!("{}: disorder: {}", files[0], line.trim_end()),
                );
                return 1;
            }
        }
        return rc;
    }
    all_lines.sort_by(|a, b| cmp_line(a, b));
    if unique {
        all_lines.dedup_by(|a, b| {
            // Dedup on key equality (GNU -u), not whole-line equality.
            let (ka, kb) = (
                key_bytes(strip_nl(a), key, sep),
                key_bytes(strip_nl(b), key, sep),
            );
            let key_numeric = numeric || key.is_some_and(|k| k.numeric);
            let key_fold = ignore_case || key.is_some_and(|k| k.fold);
            if key_numeric {
                parse_leading_number(ka) == parse_leading_number(kb)
            } else if key_fold {
                fold_case(ka) == fold_case(kb)
            } else {
                ka == kb
            }
        });
    }
    let mut out_data: Vec<u8> = Vec::new();
    for line in &all_lines {
        out_data.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            out_data.push(b'\n');
        }
    }
    match output {
        Some(path) => match fs::write(&path, &out_data) {
            Ok(()) => rc,
            Err(e) => io_err("sort", &path, &e),
        },
        None => {
            if write_stdout(&out_data).is_err() {
                1
            } else {
                rc
            }
        }
    }
}

// ---------------------------------------------------------------- uniq ---

pub fn uniq(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "f:s:w:",
        &[
            ("count", 'c'),
            ("repeated", 'd'),
            ("unique", 'u'),
            ("ignore-case", 'i'),
            ("skip-fields", 'f'),
            ("skip-chars", 's'),
            ("check-chars", 'w'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("uniq", &e);
            return EXIT_USAGE;
        }
    };
    let count = args.has('c');
    let repeated = args.has('d');
    let unique_only = args.has('u');
    let ignore_case = args.has('i');
    let skip_fields: usize = args.val('f').and_then(|s| s.parse().ok()).unwrap_or(0);
    let skip_chars: usize = args.val('s').and_then(|s| s.parse().ok()).unwrap_or(0);
    let check_chars: Option<usize> = args.val('w').and_then(|s| s.parse().ok());
    let files = args.args.clone();
    let (input, output) = match files.len() {
        0 => ("-".to_string(), None),
        1 => (files[0].clone(), None),
        _ => (files[0].clone(), Some(files[1].clone())),
    };
    let data = match head_tail_source(&input) {
        Ok(d) => d,
        Err(e) => return io_err("uniq", &input, &e),
    };
    let key_of = |line: &[u8]| -> Vec<u8> {
        let body = if line.ends_with(b"\n") {
            &line[..line.len() - 1]
        } else {
            line
        };
        // Skip fields (blank-separated), then chars.
        let mut fields = 0;
        let mut i = 0;
        while fields < skip_fields && i < body.len() {
            while i < body.len() && matches!(body[i], b' ' | b'\t') {
                i += 1;
            }
            while i < body.len() && !matches!(body[i], b' ' | b'\t') {
                i += 1;
            }
            fields += 1;
        }
        let start = i;
        let mut k: Vec<u8> = body[start..].to_vec();
        if skip_chars > 0 {
            k = if skip_chars >= k.len() {
                Vec::new()
            } else {
                k[skip_chars..].to_vec()
            };
        }
        if let Some(w) = check_chars {
            k.truncate(w);
        }
        if ignore_case {
            k = fold_case(&k);
        }
        k
    };
    let mut out = String::new();
    let mut prev_key: Option<Vec<u8>> = None;
    let mut prev_line: Vec<u8> = Vec::new();
    let mut run: u64 = 0;
    let flush = |prev_key: &Option<Vec<u8>>, prev_line: &[u8], run: u64, out: &mut String| {
        if prev_key.is_none() || run == 0 {
            return;
        }
        if repeated && run < 2 {
            return;
        }
        if unique_only && run > 1 {
            return;
        }
        if count {
            out.push_str(&format!("{:>7} ", run));
        }
        out.push_str(&String::from_utf8_lossy(prev_line));
        if !prev_line.ends_with(b"\n") {
            out.push('\n');
        }
    };
    for line in split_lines(&data) {
        let k = key_of(line);
        if prev_key.as_deref() == Some(k.as_slice()) {
            run += 1;
        } else {
            flush(&prev_key, &prev_line, run, &mut out);
            prev_key = Some(k);
            prev_line = line.to_vec();
            run = 1;
        }
    }
    flush(&prev_key, &prev_line, run, &mut out);
    match output {
        Some(path) => match fs::write(&path, out.as_bytes()) {
            Ok(()) => 0,
            Err(e) => io_err("uniq", &path, &e),
        },
        None => {
            if write_stdout(out.as_bytes()).is_err() {
                1
            } else {
                0
            }
        }
    }
}

// ----------------------------------------------------------------- cut ---

/// Parse a field/byte list like "1,3-5,7-" into (start, end) ranges
/// (1-based, end None = open-ended). Errors are plain strings.
fn parse_ranges(s: &str) -> Result<Vec<(usize, Option<usize>)>, String> {
    let mut ranges = Vec::new();
    for part in s.split(',') {
        if part.is_empty() {
            return Err(format!("invalid range '{s}'"));
        }
        match part.split_once('-') {
            Some((a, b)) => {
                let start: usize = if a.is_empty() {
                    1
                } else {
                    a.parse().map_err(|_| format!("invalid range '{s}'"))?
                };
                let end: Option<usize> = if b.is_empty() {
                    None
                } else {
                    Some(b.parse().map_err(|_| format!("invalid range '{s}'"))?)
                };
                if start == 0 || end.is_some_and(|e| e < start) {
                    return Err(format!("invalid range '{s}'"));
                }
                ranges.push((start, end));
            }
            None => {
                let n: usize = part.parse().map_err(|_| format!("invalid range '{s}'"))?;
                if n == 0 {
                    return Err(format!("invalid range '{s}'"));
                }
                ranges.push((n, Some(n)));
            }
        }
    }
    ranges.sort();
    Ok(ranges)
}

fn in_ranges(n: usize, ranges: &[(usize, Option<usize>)]) -> bool {
    ranges
        .iter()
        .any(|(s, e)| n >= *s && e.is_none_or(|e| n <= e))
}

pub fn cut(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "d:f:c:b:",
        &[
            ("delimiter", 'd'),
            ("fields", 'f'),
            ("characters", 'c'),
            ("bytes", 'b'),
            ("only-delimited", 's'),
            ("complement", 'C'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("cut", &e);
            return EXIT_USAGE;
        }
    };
    let delim: u8 = args
        .val('d')
        .and_then(|s| s.as_bytes().first().copied())
        .unwrap_or(b'\t');
    let only_delimited = args.has('s');
    let complement = args.has('C');
    let mode = if let Some(f) = args.val('f') {
        ("f", f.to_string())
    } else if let Some(c) = args.val('c') {
        ("c", c.to_string())
    } else if let Some(b) = args.val('b') {
        ("b", b.to_string())
    } else {
        err(
            "cut",
            "you must specify a list of bytes, characters, or fields",
        );
        return EXIT_USAGE;
    };
    let ranges = match parse_ranges(&mode.1) {
        Ok(r) => r,
        Err(e) => {
            err("cut", &e);
            return EXIT_USAGE;
        }
    };
    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let mut out: Vec<u8> = Vec::new();
    let mut rc = 0;
    for name in &files {
        let data = match head_tail_source(name) {
            Ok(d) => d,
            Err(e) => {
                rc = io_err("cut", name, &e);
                continue;
            }
        };
        for line in split_lines(&data) {
            let (body, nl) = if line.ends_with(b"\n") {
                (&line[..line.len() - 1], true)
            } else {
                (line, false)
            };
            let selected: Vec<u8> = if mode.0 == "f" {
                if !body.contains(&delim) {
                    if only_delimited {
                        continue;
                    }
                    body.to_vec()
                } else {
                    let fields: Vec<&[u8]> = body.split(|&b| b == delim).collect();
                    let mut picked: Vec<&[u8]> = Vec::new();
                    for (i, f) in fields.iter().enumerate() {
                        let keep = in_ranges(i + 1, &ranges);
                        if keep != complement {
                            picked.push(f);
                        }
                    }
                    let mut joined: Vec<u8> = Vec::new();
                    for (i, f) in picked.iter().enumerate() {
                        if i > 0 {
                            joined.push(delim);
                        }
                        joined.extend_from_slice(f);
                    }
                    joined
                }
            } else {
                // -c / -b: byte positions (identical for our byte input).
                let mut picked: Vec<u8> = Vec::new();
                for (i, b) in body.iter().enumerate() {
                    let keep = in_ranges(i + 1, &ranges);
                    if keep != complement {
                        picked.push(*b);
                    }
                }
                picked
            };
            out.extend_from_slice(&selected);
            if nl {
                out.push(b'\n');
            }
        }
    }
    if write_stdout(&out).is_err() {
        return 1;
    }
    rc
}

// ------------------------------------------------------------------ tr ---

/// Expand a tr set spec into a byte list: ranges, escapes, classes.
fn expand_set(spec: &str) -> Result<Vec<u8>, String> {
    let bytes = spec.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b':' {
            // [:class:]
            let end = spec[i + 2..]
                .find(":]")
                .ok_or_else(|| "invalid class in tr set".to_string())?;
            let class = &spec[i + 2..i + 2 + end];
            let members: Vec<u8> = match class {
                "alpha" => (b'a'..=b'z').chain(b'A'..=b'Z').collect(),
                "digit" => (b'0'..=b'9').collect(),
                "alnum" => (b'0'..=b'9')
                    .chain(b'a'..=b'z')
                    .chain(b'A'..=b'Z')
                    .collect(),
                "upper" => (b'A'..=b'Z').collect(),
                "lower" => (b'a'..=b'z').collect(),
                "space" => vec![b' ', b'\t', b'\n', 0x0b, 0x0c, b'\r'],
                "blank" => vec![b' ', b'\t'],
                "punct" => (33u8..=47)
                    .chain(58..=64)
                    .chain(91..=96)
                    .chain(123..=126)
                    .collect(),
                "cntrl" => (0u8..=31).chain(std::iter::once(127)).collect(),
                "print" => (32u8..=126).collect(),
                "graph" => (33u8..=126).collect(),
                "xdigit" => (b'0'..=b'9')
                    .chain(b'a'..=b'f')
                    .chain(b'A'..=b'F')
                    .collect(),
                _ => return Err(format!("invalid character class '{class}'")),
            };
            out.extend_from_slice(&members);
            i += 2 + end + 2;
            continue;
        }
        let mut c = bytes[i];
        if c == b'\\' && i + 1 < bytes.len() {
            i += 1;
            c = match bytes[i] {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                b'\\' => b'\\',
                b'a' => 7,
                b'b' => 8,
                b'f' => 12,
                b'v' => 11,
                b'0'..=b'7' => {
                    let mut v: u32 = (bytes[i] - b'0') as u32;
                    let mut j = i + 1;
                    while j < bytes.len() && j < i + 3 && (b'0'..=b'7').contains(&bytes[j]) {
                        v = v * 8 + (bytes[j] - b'0') as u32;
                        j += 1;
                    }
                    i = j - 1;
                    v as u8
                }
                other => other,
            };
        }
        // Range `x-y`?
        if i + 2 < bytes.len() && bytes[i + 1] == b'-' {
            let hi = bytes[i + 2];
            if hi >= c {
                for v in c..=hi {
                    out.push(v);
                }
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    Ok(out)
}

pub fn tr(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("delete", 'd'),
            ("squeeze-repeats", 's'),
            ("complement", 'c'),
            ("complement", 'C'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("tr", &e);
            return EXIT_USAGE;
        }
    };
    let delete = args.has('d');
    let squeeze = args.has('s');
    let complement = args.has('c') || args.has('C');
    let sets = &args.args;
    if sets.is_empty() {
        err("tr", "missing operand");
        return EXIT_USAGE;
    }
    if delete && sets.len() > 2 {
        err("tr", "extra operand");
        return EXIT_USAGE;
    }
    if !delete && sets.len() > 2 {
        err("tr", "extra operand");
        return EXIT_USAGE;
    }
    let set1 = match expand_set(&sets[0]) {
        Ok(s) => s,
        Err(e) => {
            err("tr", &e);
            return EXIT_USAGE;
        }
    };
    let set2: Vec<u8> = if sets.len() > 1 {
        match expand_set(&sets[1]) {
            Ok(s) => s,
            Err(e) => {
                err("tr", &e);
                return EXIT_USAGE;
            }
        }
    } else {
        Vec::new()
    };
    // Membership tables (256 bytes).
    let mut in1 = [false; 256];
    if complement {
        for b in &set1 {
            in1[*b as usize] = true;
        }
        let mut comp = [true; 256];
        for b in 0..256 {
            comp[b] = !in1[b];
        }
        in1 = comp;
    } else {
        for b in &set1 {
            in1[*b as usize] = true;
        }
    }
    let mut in2 = [false; 256];
    for b in &set2 {
        in2[*b as usize] = true;
    }
    // Translation table: byte → replacement byte (identity default).
    let mut xlat: [u8; 256] = core::array::from_fn(|i| i as u8);
    if !delete {
        // The effective source set is set1 (or its complement).
        let src: Vec<u8> = (0u8..=255).filter(|b| in1[*b as usize]).collect();
        for (i, b) in src.iter().enumerate() {
            let rep = if set2.is_empty() {
                *b
            } else if i < set2.len() {
                set2[i]
            } else {
                *set2.last().unwrap()
            };
            xlat[*b as usize] = rep;
        }
    }
    let data = match read_stdin() {
        Ok(d) => d,
        Err(e) => return io_err("tr", "standard input", &e),
    };
    // Squeeze target: the output set (SET2) when one is given, else SET1.
    // Deleted bytes do not break a squeeze run (the deleted byte never
    // reaches the output).
    let has_set2 = sets.len() > 1;
    let mut out: Vec<u8> = Vec::with_capacity(data.len());
    let mut prev: Option<u8> = None;
    for &b in &data {
        if delete && in1[b as usize] {
            continue;
        }
        let t = if delete { b } else { xlat[b as usize] };
        if squeeze {
            let squeezable = if has_set2 {
                in2[t as usize]
            } else {
                in1[b as usize]
            };
            if squeezable && prev == Some(t) {
                continue;
            }
        }
        out.push(t);
        prev = Some(t);
    }
    match write_stdout(&out) {
        Ok(()) => 0,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(e) => io_err("tr", "standard output", &e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wc_counts_lines_words_bytes() {
        let c = wc_count(b"hello world\nfoo\n");
        assert_eq!((c.lines, c.words, c.bytes), (2, 3, 16));
    }

    #[test]
    fn wc_max_line() {
        let c = wc_count(b"ab\nabcdef");
        assert_eq!(c.max_line, 6);
    }

    #[test]
    fn leading_number_parses() {
        assert_eq!(parse_leading_number(b"  -12.5abc"), -12.5);
        assert_eq!(parse_leading_number(b"abc"), 0.0);
        assert_eq!(parse_leading_number(b"42"), 42.0);
    }

    #[test]
    fn ranges_parse() {
        assert_eq!(
            parse_ranges("1,3-5,7-").unwrap(),
            vec![(1, Some(1)), (3, Some(5)), (7, None)]
        );
        assert!(parse_ranges("0").is_err());
        assert!(in_ranges(4, &[(3, Some(5))]));
        assert!(!in_ranges(6, &[(3, Some(5))]));
        assert!(in_ranges(99, &[(7, None)]));
    }

    #[test]
    fn tr_set_expands() {
        assert_eq!(
            expand_set("a-z").unwrap(),
            (b'a'..=b'z').collect::<Vec<u8>>()
        );
        assert_eq!(expand_set("\\n\\t").unwrap(), vec![b'\n', b'\t']);
        assert_eq!(expand_set("[:digit:]").unwrap().len(), 10);
        assert!(expand_set("[:bogus:]").is_err());
    }

    #[test]
    fn key_spec_parse() {
        assert_eq!(
            parse_key_spec("2,3").map(|k| (k.start, k.end)),
            Some((2, Some(3)))
        );
        assert!(parse_key_spec("0").is_none());
    }
}
