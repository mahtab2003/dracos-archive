//! Brace expansion for dracsh: `{a,b,c}`, `{1..5}`, `{a..e}`.
//!
//! Runs before other expansions (bash order). Only unquoted literal
//! parts are scanned: a brace group that contains an expansion part
//! (`$VAR`, `$(...)`, …) is left literal, since the group spans
//! several `WordPart`s. Quoted braces are literal by construction.

use crate::lexer::{Word, WordPart};

/// Expand the first brace group found in `word` (recursively, so
/// `{a,b}{c,d}` yields four words). Returns one word when there is
/// no expandable group.
pub fn brace_expand(word: &Word) -> Vec<Word> {
    for (idx, part) in word.parts.iter().enumerate() {
        let WordPart::Literal(text) = part else {
            continue;
        };
        let Some((open, close)) = find_brace_group(text) else {
            continue;
        };
        let pre = &text[..open];
        let inner = &text[open + 1..close];
        let post = &text[close + 1..];
        let alternatives = match split_alternatives(inner) {
            Some(alts) => alts,
            None => match expand_range(inner) {
                Some(vals) => vals,
                None => continue, // not a brace group; try later parts
            },
        };
        let mut out = Vec::new();
        for alt in alternatives {
            let mut parts = word.parts.clone();
            let mut new_text = String::with_capacity(pre.len() + alt.len() + post.len());
            new_text.push_str(pre);
            new_text.push_str(&alt);
            new_text.push_str(post);
            parts[idx] = WordPart::Literal(new_text);
            let new_word = Word { parts };
            // Recurse: the result may hold further groups.
            out.extend(brace_expand(&new_word));
        }
        return out;
    }
    vec![word.clone()]
}

/// Find the first `{...}` group in `text` whose content holds a
/// top-level comma or looks like a `..` range. Returns the byte
/// indices of the braces. Nested groups are skipped over so the
/// *outer* group is found first.
fn find_brace_group(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let mut depth = 1usize;
        let mut j = i + 1;
        while j < bytes.len() {
            match bytes[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let inner = &text[i + 1..j];
                        if is_brace_content(inner) {
                            return Some((i, j));
                        }
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        i += 1;
    }
    None
}

/// Is `inner` a brace-expansion payload: a top-level comma, or a
/// `X..Y[..Z]` range?
fn is_brace_content(inner: &str) -> bool {
    if split_alternatives(inner).is_some() {
        return true;
    }
    expand_range(inner).is_some()
}

/// Split `inner` on top-level commas (nesting-aware). `None` when
/// there is no top-level comma.
fn split_alternatives(inner: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut saw_comma = false;
    for c in inner.chars() {
        match c {
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ',' if depth == 0 => {
                saw_comma = true;
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    if !saw_comma {
        return None;
    }
    parts.push(cur);
    Some(parts)
}

/// Expand a `X..Y` or `X..Y..Z` range into its values. Numeric
/// ranges keep zero-padding (`{01..03}` → `01 02 03`); single-char
/// ranges step through the alphabet. `None` when not a range.
fn expand_range(inner: &str) -> Option<Vec<String>> {
    let mut chunks = inner.split("..");
    let start = chunks.next()?;
    let end = chunks.next()?;
    let step = match chunks.next() {
        Some(s) => s,
        None => "",
    };
    if chunks.next().is_some() {
        return None;
    }
    let step: i64 = if step.is_empty() {
        1
    } else {
        step.parse::<i64>().ok()?.abs()
    };
    if step == 0 {
        return None;
    }
    // Numeric range.
    if let (Ok(a), Ok(b)) = (start.parse::<i64>(), end.parse::<i64>()) {
        let digits = |s: &str| s.trim_start_matches('-').len();
        let padded = |s: &str| {
            let d = s.trim_start_matches('-');
            d.len() > 1 && d.starts_with('0')
        };
        let width = if padded(start) || padded(end) {
            digits(start).max(digits(end))
        } else {
            0
        };
        let mut out = Vec::new();
        let mut v = a;
        loop {
            if width > 0 {
                let sign = if v < 0 { "-" } else { "" };
                let digits = format!("{}", v.abs());
                if digits.len() < width {
                    out.push(format!("{sign}{:0>width$}", digits, width = width));
                } else {
                    out.push(format!("{v}"));
                }
            } else {
                out.push(format!("{v}"));
            }
            if v == b {
                break;
            }
            let next = v.checked_add(if b >= a { step } else { -step })?;
            // Stop once we pass the end (either direction).
            if (b >= a && next > b) || (b < a && next < b) {
                break;
            }
            v = next;
            if out.len() > 10_000 {
                return None; // sanity cap
            }
        }
        return Some(out);
    }
    // Single-character range.
    let mut sc = start.chars();
    let mut ec = end.chars();
    let (a, b) = match (sc.next(), ec.next()) {
        (Some(a), Some(b)) if sc.next().is_none() && ec.next().is_none() => (a, b),
        _ => return None,
    };
    let (a, b) = (a as i64, b as i64);
    let mut out = Vec::new();
    let mut v = a;
    loop {
        out.push(
            char::from_u32(v as u32)
                .map(|c| c.to_string())
                .unwrap_or_default(),
        );
        if v == b {
            break;
        }
        let next = v + if b >= a { step } else { -step };
        if (b >= a && next > b) || (b < a && next < b) {
            break;
        }
        v = next;
        if out.len() > 10_000 {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex_word;

    fn expand(text: &str) -> Vec<String> {
        let w = lex_word(text).unwrap();
        brace_expand(&w)
            .iter()
            .map(|w| {
                w.parts
                    .iter()
                    .map(|p| match p {
                        WordPart::Literal(s) => s.clone(),
                        WordPart::SingleQuoted(s) => s.clone(),
                        WordPart::DoubleQuoted(inner) => inner
                            .iter()
                            .map(|p| match p {
                                WordPart::Literal(s) => s.clone(),
                                _ => "?".to_string(),
                            })
                            .collect(),
                        _ => "?".to_string(),
                    })
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn alternatives() {
        assert_eq!(expand("{a,b,c}"), vec!["a", "b", "c"]);
        assert_eq!(expand("x{a,b}y"), vec!["xay", "xby"]);
        assert_eq!(expand("{a,b}{c,d}"), vec!["ac", "ad", "bc", "bd"]);
        assert_eq!(expand("{{a,b},c}"), vec!["a", "b", "c"]);
        assert_eq!(expand("a{b,{c,d}}e"), vec!["abe", "ace", "ade"]);
        // No comma, no range: literal.
        assert_eq!(expand("{a}"), vec!["{a}"]);
        assert_eq!(expand("{}"), vec!["{}"]);
        // Quoted braces are literal.
        assert_eq!(expand("'{a,b}'"), vec!["{a,b}"]);
    }

    #[test]
    fn ranges() {
        assert_eq!(expand("{1..3}"), vec!["1", "2", "3"]);
        assert_eq!(expand("{3..1}"), vec!["3", "2", "1"]);
        assert_eq!(expand("{1..6..2}"), vec!["1", "3", "5"]);
        assert_eq!(expand("{01..03}"), vec!["01", "02", "03"]);
        assert_eq!(expand("{a..c}"), vec!["a", "b", "c"]);
        assert_eq!(expand("{c..a}"), vec!["c", "b", "a"]);
        assert_eq!(expand("f{1..2}.txt"), vec!["f1.txt", "f2.txt"]);
        assert_eq!(expand("{-1..1}"), vec!["-1", "0", "1"]);
    }
}
