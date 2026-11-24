//! Glob expansion for dracsh: `* ? [...]` pathname matching.
//!
//! Rules (POSIX-ish): `*` matches any run of characters except `/`,
//! `?` one character except `/`, `[...]` a character class (ranges,
//! `!`/`^` negation, `]` first is literal). A leading `.` in a path
//! component is matched only when the pattern component also starts
//! with `.`. No match → the pattern is left literal (the caller decides).

/// Match `name` against a single-component glob `pattern`.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    match_here(&p, 0, &n, 0, false)
}

/// Match `name` against a glob `pattern` as used by `case` and
/// `[[ ... == ... ]]`: `*` and `?` match `/` too (POSIX pattern
/// matching, not pathname matching).
pub fn glob_match_pattern(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    match_here(&p, 0, &n, 0, true)
}

fn match_here(p: &[char], mut pi: usize, n: &[char], mut ni: usize, allow_slash: bool) -> bool {
    while pi < p.len() {
        match p[pi] {
            '*' => {
                // Collapse runs of `*`, then try every split point.
                while pi < p.len() && p[pi] == '*' {
                    pi += 1;
                }
                if pi == p.len() {
                    return true;
                }
                for skip in ni..=n.len() {
                    if !allow_slash && skip > ni && n[skip - 1] == '/' {
                        break; // `*` may not cross `/` in pathnames
                    }
                    if match_here(p, pi, n, skip, allow_slash) {
                        return true;
                    }
                }
                return false;
            }
            '?' => {
                if ni >= n.len() || (!allow_slash && n[ni] == '/') {
                    return false;
                }
                pi += 1;
                ni += 1;
            }
            '[' => {
                if ni >= n.len() || (!allow_slash && n[ni] == '/') {
                    return false;
                }
                let (matched, next_pi) = match_class(p, pi, n[ni]);
                if !matched {
                    return false;
                }
                pi = next_pi;
                ni += 1;
            }
            '\\' => {
                if pi + 1 >= p.len() {
                    return false;
                }
                if ni >= n.len() || n[ni] != p[pi + 1] {
                    return false;
                }
                pi += 2;
                ni += 1;
            }
            c => {
                if ni >= n.len() || n[ni] != c {
                    return false;
                }
                pi += 1;
                ni += 1;
            }
        }
    }
    ni == n.len()
}

/// Match a `[...]` class starting at `p[start]` (`'['`) against `c`.
/// Returns `(matched, index just past the closing ']')`. An unterminated
/// class matches nothing (the caller treats the pattern as literal text
/// only when the whole glob fails, which keeps `[` usable in filenames).
fn match_class(p: &[char], start: usize, c: char) -> (bool, usize) {
    let mut i = start + 1;
    let mut negate = false;
    if i < p.len() && (p[i] == '!' || p[i] == '^') {
        negate = true;
        i += 1;
    }
    // A `]` as the first class char is a literal member.
    let mut first = true;
    let mut matched = false;
    while i < p.len() {
        if p[i] == ']' && !first {
            return (matched != negate, i + 1);
        }
        first = false;
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            if p[i] <= c && c <= p[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if p[i] == c {
                matched = true;
            }
            i += 1;
        }
    }
    // Unterminated class: never matches.
    (false, p.len())
}

fn has_glob_chars(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '*' | '?' | '['))
}

/// Expand a pathname pattern into sorted matches. The pattern may
/// contain glob characters in directory components too. Returns an
/// empty vec when nothing matches.
pub fn glob_expand(pattern: &str) -> Vec<String> {
    let (dir, file) = match pattern.rfind('/') {
        Some(idx) => (&pattern[..idx], &pattern[idx + 1..]),
        None => (".", pattern),
    };
    let mut results = Vec::new();
    // Directories in the pattern are expanded first.
    let dirs: Vec<String> = if dir == "." || dir.is_empty() {
        vec![if dir.is_empty() {
            "/".to_string()
        } else {
            ".".to_string()
        }]
    } else if has_glob_chars(dir) {
        glob_expand(dir)
    } else {
        vec![dir.to_string()]
    };
    for d in dirs {
        let entries = match std::fs::read_dir(&d) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Hidden files are matched only by a pattern that starts
            // with a literal `.`.
            if name.starts_with('.') && !file.starts_with('.') {
                continue;
            }
            if glob_match(file, &name) {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let full = if d == "." {
                name
            } else if d == "/" {
                format!("/{name}")
            } else {
                format!("{d}/{name}")
            };
            results.push(full);
        }
    }
    results.sort();
    results
}

/// Does this text contain any unquoted glob metacharacters?
pub fn contains_glob(s: &str) -> bool {
    has_glob_chars(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_matching() {
        assert!(glob_match("*.txt", "a.txt"));
        assert!(!glob_match("*.txt", "a.md"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(glob_match("[a-z]at", "cat"));
        assert!(!glob_match("[a-z]at", "1at"));
        assert!(glob_match("[!a-z]at", "1at"));
        assert!(glob_match("[]a]b", "]b"));
        assert!(glob_match("a*b*c", "axbyc"));
        assert!(!glob_match("a*b", "abc/c"));
        assert!(glob_match("file[0-9].log", "file3.log"));
        // Pathname matching: `*` and `?` and `[...]` do not cross `/`.
        assert!(!glob_match("*.txt", "a/b.txt"));
        assert!(!glob_match("a?c", "a/c"));
        assert!(!glob_match("a[/]c", "a/c"));
        // Pattern matching (`case` / `[[ == ]]`): `*` and `?` cross `/`.
        assert!(glob_match_pattern("*.txt", "a/b.txt"));
        assert!(glob_match_pattern("a?c", "a/c"));
        assert!(glob_match_pattern("/usr/*", "/usr/bin/sh"));
        assert!(!glob_match_pattern("a*c", "a/c/d"));
        assert!(glob_match_pattern("a*c", "a/c"));
    }

    #[test]
    fn expand_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("dracsh-glob-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a1.txt", "a2.txt", "b.md", ".hidden.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let pat = format!("{}/*.txt", dir.display());
        let got = glob_expand(&pat);
        assert_eq!(got.len(), 2, "hidden file must not match `*`");
        assert!(got[0].ends_with("a1.txt"));
        let pat2 = format!("{}/.*.txt", dir.display());
        let got2 = glob_expand(&pat2);
        assert_eq!(got2.len(), 1);
        assert!(got2[0].ends_with(".hidden.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
