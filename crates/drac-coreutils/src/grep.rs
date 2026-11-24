//! grep — search lines for a pattern.
//!
//! Parity target: busybox 1.36.1 + GNU. Regexes use the dracsh
//! backtracking engine (`dracsh::regex`), which supports `^ $ . * + ?
//! {m,n} [...] (...) | \d \w \s` and escapes. `-F` is a literal search.
//! Covered options: -i -v -n -c -l -q -x -F -E -r -H -h -e -w -o.
//! Debt: -i with a regex folds case by rewriting the pattern (see
//! `fold_pattern`).

use crate::{err, io_err, parse_args, read_file, read_stdin, split_lines, EXIT_USAGE};
use dracsh::regex::Regex;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Rewrite a pattern so it matches case-insensitively: every ASCII
/// letter outside a class becomes `[aA]`; inside a class each letter
/// (and each letter range) gains its opposite-case twin.
fn fold_pattern(pat: &str) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            out.push(c);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '[' {
            // Copy the class, folding letters inside it.
            out.push('[');
            i += 1;
            if i < chars.len() && chars[i] == '^' {
                out.push('^');
                i += 1;
            }
            if i < chars.len() && chars[i] == ']' {
                out.push(']');
                i += 1;
            }
            while i < chars.len() && chars[i] != ']' {
                let lo = chars[i];
                if lo == '\\' && i + 1 < chars.len() {
                    out.push(lo);
                    out.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
                    // Range lo-hi.
                    let hi = chars[i + 2];
                    out.push(lo);
                    out.push('-');
                    out.push(hi);
                    if lo.is_ascii_alphabetic() && hi.is_ascii_alphabetic() {
                        out.push(lo.to_ascii_uppercase());
                        out.push('-');
                        out.push(hi.to_ascii_uppercase());
                    }
                    i += 3;
                } else {
                    out.push(lo);
                    if lo.is_ascii_alphabetic() {
                        out.push(if lo.is_ascii_lowercase() {
                            lo.to_ascii_uppercase()
                        } else {
                            lo.to_ascii_lowercase()
                        });
                    }
                    i += 1;
                }
            }
            if i < chars.len() {
                out.push(']');
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphabetic() {
            out.push('[');
            out.push(c.to_ascii_lowercase());
            out.push(c.to_ascii_uppercase());
            out.push(']');
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

struct Matcher {
    fixed: Option<Vec<String>>,
    regex: Option<Regex>,
    whole_line: bool,
    ignore_case: bool,
    word_only: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Matcher {
    /// Is the span word-bounded inside `line` (chars at both ends, if
    /// any, are not word characters)?
    fn word_bounded(&self, line: &str, start: usize, end: usize) -> bool {
        let chars: Vec<char> = line.chars().collect();
        if start > 0 && is_word_char(chars[start - 1]) {
            return false;
        }
        if end < chars.len() && is_word_char(chars[end]) {
            return false;
        }
        true
    }

    /// All non-overlapping match spans (char indices) in `line`.
    /// With `-x` there is at most one span: the whole line, iff the
    /// line matches as a whole.
    fn find_matches(&self, line: &str) -> Vec<(usize, usize)> {
        if self.whole_line {
            if self.matches_whole_line_aware(line) {
                return vec![(0, line.chars().count())];
            }
            return Vec::new();
        }
        if let Some(patterns) = &self.fixed {
            let chars: Vec<char> = line.chars().collect();
            let pats: Vec<Vec<char>> = patterns.iter().map(|p| p.chars().collect()).collect();
            let mut out = Vec::new();
            let mut i = 0;
            while i < chars.len() {
                let mut matched: Option<usize> = None;
                for p in &pats {
                    if p.is_empty() || i + p.len() > chars.len() {
                        continue;
                    }
                    let eq = if self.ignore_case {
                        chars[i..i + p.len()]
                            .iter()
                            .zip(p.iter())
                            .all(|(a, b)| a.eq_ignore_ascii_case(b))
                    } else {
                        chars[i..i + p.len()] == p[..]
                    };
                    if eq {
                        matched = Some(p.len());
                        break;
                    }
                }
                if let Some(len) = matched {
                    out.push((i, i + len));
                    i += len;
                } else {
                    i += 1;
                }
            }
            out
        } else if let Some(r) = &self.regex {
            r.find_iter(line)
        } else {
            Vec::new()
        }
    }

    fn matches(&self, line: &str) -> bool {
        if self.word_only {
            return self
                .find_matches(line)
                .iter()
                .any(|&(s, e)| self.word_bounded(line, s, e));
        }
        self.matches_whole_line_aware(line)
    }

    /// The unanchored test plus the `-x` whole-line rule (exact
    /// equality for `-F`; the regex was wrapped in `^(...)$`).
    fn matches_whole_line_aware(&self, line: &str) -> bool {
        let hay = line;
        let hit = if let Some(patterns) = &self.fixed {
            patterns.iter().any(|f| {
                if self.ignore_case {
                    hay.to_ascii_lowercase().contains(&f.to_ascii_lowercase())
                } else {
                    hay.contains(f.as_str())
                }
            })
        } else if let Some(r) = &self.regex {
            r.is_match(hay)
        } else {
            false
        };
        if self.whole_line && hit {
            // Re-check as a full-line match: the regex was wrapped in
            // ^(...)$ at compile time; a fixed pattern needs an exact
            // equality test.
            if let Some(patterns) = &self.fixed {
                patterns.iter().any(|f| {
                    if self.ignore_case {
                        hay.eq_ignore_ascii_case(f)
                    } else {
                        hay == f
                    }
                })
            } else {
                hit
            }
        } else {
            hit
        }
    }
}

pub fn grep(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "e:",
        &[
            ("ignore-case", 'i'),
            ("invert-match", 'v'),
            ("line-number", 'n'),
            ("count", 'c'),
            ("files-with-matches", 'l'),
            ("quiet", 'q'),
            ("line-regexp", 'x'),
            ("fixed-strings", 'F'),
            ("extended-regexp", 'E'),
            ("recursive", 'r'),
            ("with-filename", 'H'),
            ("no-filename", 'h'),
            ("word-regexp", 'w'),
            ("only-matching", 'o'),
            ("regexp", 'e'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("grep", &e);
            return EXIT_USAGE;
        }
    };
    let ignore_case = args.has('i');
    let invert = args.has('v');
    let show_number = args.has('n');
    let count_only = args.has('c');
    let files_only = args.has('l');
    let quiet = args.has('q');
    let whole_line = args.has('x');
    let fixed = args.has('F');
    let recursive = args.has('r');
    let with_filename = args.has('H');
    let no_filename = args.has('h');
    let word_only = args.has('w');
    let only_matching = args.has('o');

    let mut patterns: Vec<String> = args.vals('e').iter().map(|s| s.to_string()).collect();
    let mut files: Vec<String> = args.args.clone();
    if patterns.is_empty() {
        if files.is_empty() {
            err("grep", "missing pattern");
            return EXIT_USAGE;
        }
        patterns.push(files.remove(0));
    }
    if patterns.len() > 1 && !fixed {
        // Multiple -e patterns: join as alternation (the engine has |).
        patterns = vec![format!("({})", patterns.join("|"))];
    }

    let matcher = if fixed {
        Matcher {
            fixed: Some(patterns),
            regex: None,
            whole_line,
            ignore_case,
            word_only,
        }
    } else {
        let pat = if whole_line {
            format!("^({})$", patterns[0])
        } else {
            patterns[0].clone()
        };
        let pat = if ignore_case { fold_pattern(&pat) } else { pat };
        match Regex::new(&pat) {
            Ok(r) => Matcher {
                fixed: None,
                regex: Some(r),
                whole_line,
                ignore_case,
                word_only,
            },
            Err(e) => {
                err("grep", &format!("invalid regex: {e}"));
                return EXIT_USAGE;
            }
        }
    };

    // Collect the files to search (expanding -r directories).
    let mut targets: Vec<String> = Vec::new();
    if files.is_empty() {
        targets.push("-".to_string());
    } else {
        for f in &files {
            let p = Path::new(f);
            if recursive && p.is_dir() {
                let mut stack = vec![p.to_path_buf()];
                while let Some(dir) = stack.pop() {
                    let Ok(rd) = fs::read_dir(&dir) else { continue };
                    let mut entries: Vec<_> = rd.flatten().collect();
                    entries.sort_by_key(|e| e.file_name());
                    for e in entries {
                        let ep = e.path();
                        if ep.is_dir() {
                            stack.push(ep);
                        } else {
                            targets.push(ep.to_string_lossy().into_owned());
                        }
                    }
                }
            } else {
                targets.push(f.clone());
            }
        }
    }
    let show_name = (targets.len() > 1 || with_filename) && !no_filename;

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut any_match = false;
    let mut had_error = false;
    let mut rc = 1; // grep exits 1 when nothing matches
    for name in &targets {
        let data = if name == "-" {
            match read_stdin() {
                Ok(d) => d,
                Err(e) => {
                    rc = io_err("grep", "standard input", &e);
                    continue;
                }
            }
        } else {
            match read_file(name) {
                Ok(d) => d,
                Err(e) => {
                    // GNU grep exits 2 on a file error (1 = no match),
                    // and an error beats a match in another file.
                    if !quiet {
                        let _ = io_err("grep", name, &e);
                    }
                    had_error = true;
                    rc = 2;
                    continue;
                }
            }
        };
        let binary = data.contains(&0);
        let mut count: u64 = 0;
        let mut file_lines: Vec<(u64, String)> = Vec::new();
        for (i, raw) in split_lines(&data).iter().enumerate() {
            let text = String::from_utf8_lossy(raw);
            let body = text.strip_suffix('\n').unwrap_or(&text);
            let hit = matcher.matches(body);
            let hit = if invert { !hit } else { hit };
            if hit {
                any_match = true;
                rc = 0;
                count += 1;
                if !count_only && !files_only {
                    if only_matching && !invert {
                        // `-o`: one output line per match span.
                        let chars: Vec<char> = body.chars().collect();
                        for (s, e) in matcher.find_matches(body) {
                            if word_only && !matcher.word_bounded(body, s, e) {
                                continue;
                            }
                            let m: String = chars[s..e].iter().collect();
                            file_lines.push(((i + 1) as u64, m));
                        }
                    } else if !only_matching {
                        // `-v -o` prints nothing: an inverted line has
                        // no match to print.
                        file_lines.push(((i + 1) as u64, body.to_string()));
                    }
                }
                if quiet {
                    break;
                }
            }
        }
        if quiet && any_match {
            return if had_error { 2 } else { 0 };
        }
        if files_only {
            if count > 0 {
                let _ = writeln!(out, "{name}");
            }
            continue;
        }
        if count_only {
            if show_name {
                let _ = writeln!(out, "{name}:{count}");
            } else {
                let _ = writeln!(out, "{count}");
            }
            continue;
        }
        if binary && count > 0 {
            let _ = writeln!(out, "Binary file {name} matches");
            continue;
        }
        for (lineno, line) in &file_lines {
            let mut prefix = String::new();
            if show_name {
                prefix.push_str(name);
                prefix.push(':');
            }
            if show_number {
                prefix.push_str(&format!("{lineno}:"));
            }
            let _ = writeln!(out, "{prefix}{line}");
        }
    }
    let _ = out.flush();
    if quiet {
        if had_error {
            2
        } else if any_match {
            0
        } else {
            1
        }
    } else if had_error {
        2
    } else {
        rc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_pattern_letters_and_ranges() {
        assert_eq!(fold_pattern("abc"), "[aA][bB][cC]");
        assert_eq!(fold_pattern("[a-z]"), "[a-zA-Z]");
        assert_eq!(fold_pattern("a.c"), "[aA].[cC]");
        assert_eq!(fold_pattern("\\d+"), "\\d+");
    }

    #[test]
    fn fixed_matcher_case_insensitive() {
        let m = Matcher {
            fixed: Some(vec!["Hello".to_string()]),
            regex: None,
            whole_line: false,
            ignore_case: true,
            word_only: false,
        };
        assert!(m.matches("say HELLO there"));
        assert!(!m.matches("goodbye"));
    }
}
