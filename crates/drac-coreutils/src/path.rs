//! Path applets: basename, dirname.
//!
//! Parity target: busybox 1.36.1 + GNU.

use crate::{err, EXIT_USAGE};

fn strip_trailing_slashes(s: &str) -> &str {
    let t = s.trim_end_matches('/');
    if t.is_empty() {
        "/"
    } else {
        t
    }
}

pub fn basename(argv: &[String]) -> i32 {
    let args = argv;
    let mut multiple = false;
    let mut suffix_opt: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-a" || a == "--multiple" {
            multiple = true;
        } else if a == "-s" || a == "--suffix" {
            i += 1;
            let Some(s) = args.get(i) else {
                err("basename", "option requires an argument -- 's'");
                return EXIT_USAGE;
            };
            suffix_opt = Some(s.clone());
        } else if let Some(s) = a.strip_prefix("--suffix=") {
            suffix_opt = Some(s.to_string());
        } else if a == "-z" || a == "--zero" {
            // NUL-terminated output: accepted, treated as newline here
            // (busybox/GNU -z is a corner case; record as debt).
            err("basename", "option '--zero' is not supported");
            return EXIT_USAGE;
        } else if a == "--" {
            positional.extend_from_slice(&args[i + 1..]);
            break;
        } else if a.starts_with('-') && a.len() > 1 {
            err("basename", &format!("invalid option -- '{}'", &a[1..]));
            return EXIT_USAGE;
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }

    let (names, suffix): (Vec<String>, Option<String>) = if multiple {
        if suffix_opt.is_none() && positional.len() == 2 {
            // `basename -a` with two args and no -s is ambiguous; GNU
            // treats the second as a name, not a suffix.
        }
        (positional, suffix_opt)
    } else if let Some(s) = suffix_opt {
        (positional, Some(s))
    } else if positional.len() == 2 {
        (vec![positional[0].clone()], Some(positional[1].clone()))
    } else {
        (positional, None)
    };
    if names.is_empty() {
        err("basename", "missing operand");
        return EXIT_USAGE;
    }
    let mut out = String::new();
    for name in &names {
        let base = strip_trailing_slashes(name);
        let base = base.rsplit('/').next().unwrap_or(base);
        let mut base = base.to_string();
        if let Some(suf) = &suffix {
            if base != *suf && base.ends_with(suf.as_str()) {
                base.truncate(base.len() - suf.len());
            }
        }
        out.push_str(&base);
        out.push('\n');
    }
    print!("{out}");
    0
}

pub fn dirname(argv: &[String]) -> i32 {
    let mut positional: Vec<String> = Vec::new();
    for a in argv {
        if a == "--" {
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            err("dirname", &format!("invalid option -- '{}'", &a[1..]));
            return EXIT_USAGE;
        }
        positional.push(a.clone());
    }
    if positional.is_empty() {
        err("dirname", "missing operand");
        return EXIT_USAGE;
    }
    let mut out = String::new();
    for name in &positional {
        let stripped = strip_trailing_slashes(name);
        let dir = match stripped.rfind('/') {
            None => ".",
            Some(0) => "/",
            Some(idx) => {
                let d = stripped[..idx].trim_end_matches('/');
                if d.is_empty() {
                    "/"
                } else {
                    d
                }
            }
        };
        out.push_str(dir);
        out.push('\n');
    }
    print!("{out}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_slashes() {
        assert_eq!(strip_trailing_slashes("/a/b/"), "/a/b");
        assert_eq!(strip_trailing_slashes("/"), "/");
        assert_eq!(strip_trailing_slashes("///"), "/");
    }
}
