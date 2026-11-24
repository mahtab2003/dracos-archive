//! Word expansion for dracsh: variables, `${...}`, command
//! substitution, arithmetic, tilde, field splitting and globbing.
//!
//! One expanded word can become several fields (field splitting on
//! IFS) or none at all (an empty unquoted expansion vanishes).
//! Double-quoted text is never split or globbed; `"$@"` is the one
//! exception — it expands to one field per positional parameter.

use crate::arith::eval_arith;
use crate::glob::{contains_glob, glob_expand, glob_match};
use crate::lexer::{lex_word, Word, WordPart};
use crate::shell::{home_for_user, Shell};
use std::io;

/// One partially-built output field.
#[derive(Debug, Clone)]
struct Field {
    text: String,
    /// May this field be split on IFS?
    split: bool,
    /// May this field be globbed?
    glob: bool,
    /// Keep the field even when it ends up empty (quoted text).
    keep_empty: bool,
}

impl Field {
    fn new() -> Field {
        Field {
            text: String::new(),
            split: false,
            glob: false,
            keep_empty: false,
        }
    }
}

impl Shell {
    /// Expand one word into its output fields (field splitting and
    /// globbing applied).
    pub fn expand_word(&mut self, word: &Word) -> io::Result<Vec<String>> {
        let mut fields = vec![Field::new()];
        for (i, part) in word.parts.iter().enumerate() {
            match part {
                WordPart::Literal(s) => {
                    let mut s = s.clone();
                    if i == 0 && s.starts_with('~') {
                        s = self.expand_tilde(&s);
                    }
                    append_literal(&mut fields, &s, true);
                }
                WordPart::SingleQuoted(s) => {
                    append_literal(&mut fields, s, false);
                }
                WordPart::DoubleQuoted(inner) => {
                    let chunks = self.expand_double_quoted(inner)?;
                    append_chunks(&mut fields, chunks);
                }
                WordPart::Var(name) => {
                    let v = self.get_var(name).cloned().unwrap_or_default();
                    append_expansion(&mut fields, &v);
                }
                WordPart::Braced(inner) => {
                    let v = self.expand_braced(inner)?;
                    append_expansion(&mut fields, &v);
                }
                WordPart::Special(c) => match c {
                    '@' => {
                        let params = self.positional.clone();
                        append_at(&mut fields, params);
                    }
                    '*' => {
                        let joined = self.positional.join(
                            self.ifs()
                                .chars()
                                .next()
                                .map(|c| c.to_string())
                                .unwrap_or_default()
                                .as_str(),
                        );
                        append_expansion(&mut fields, &joined);
                    }
                    _ => {
                        let v = self.special_value(*c);
                        append_expansion(&mut fields, &v);
                    }
                },
                WordPart::CmdSubst(text) => {
                    let out = self.run_capture(text)?;
                    append_expansion(&mut fields, &out);
                }
                WordPart::Arith(text) => {
                    let v = eval_arith(text, self)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                    append_expansion(&mut fields, &v.to_string());
                }
            }
        }
        // Field splitting (unquoted expansions only).
        let ifs = self.ifs();
        let mut split_fields: Vec<Field> = Vec::new();
        for f in fields {
            if f.split {
                split_field(f, &ifs, &mut split_fields);
            } else {
                split_fields.push(f);
            }
        }
        // Globbing (unquoted literal parts only).
        let mut out: Vec<String> = Vec::new();
        for f in split_fields {
            if f.text.is_empty() && !f.keep_empty {
                continue; // empty unquoted expansion vanishes
            }
            if f.glob && contains_glob(&f.text) {
                let matches = glob_expand(&f.text);
                if matches.is_empty() {
                    out.push(f.text);
                } else {
                    out.extend(matches);
                }
            } else {
                out.push(f.text);
            }
        }
        Ok(out)
    }

    /// Expand a word to a single string: no field splitting, no
    /// globbing (used for assignments, redirect targets, heredoc-style
    /// contexts).
    pub fn expand_single(&mut self, word: &Word) -> io::Result<String> {
        let mut out = String::new();
        for (i, part) in word.parts.iter().enumerate() {
            match part {
                WordPart::Literal(s) => {
                    let mut s = s.clone();
                    if i == 0 && s.starts_with('~') {
                        s = self.expand_tilde(&s);
                    }
                    out.push_str(&s);
                }
                WordPart::SingleQuoted(s) => out.push_str(s),
                WordPart::DoubleQuoted(inner) => {
                    let chunks = self.expand_double_quoted(inner)?;
                    for c in chunks {
                        out.push_str(&c);
                    }
                }
                WordPart::Var(name) => {
                    if let Some(v) = self.get_var(name) {
                        out.push_str(&v.clone());
                    }
                }
                WordPart::Braced(inner) => out.push_str(&self.expand_braced(inner)?),
                WordPart::Special('@') => {
                    out.push_str(&self.positional.join(" "));
                }
                WordPart::Special('*') => {
                    out.push_str(&self.positional.join(" "));
                }
                WordPart::Special(c) => out.push_str(&self.special_value(*c)),
                WordPart::CmdSubst(text) => out.push_str(&self.run_capture(text)?),
                WordPart::Arith(text) => {
                    let v = eval_arith(text, self)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                    out.push_str(&v.to_string());
                }
            }
        }
        Ok(out)
    }

    /// Expand the parts inside double quotes. Normally one string;
    /// `"$@"` inside produces one chunk per positional parameter
    /// (prefix attaches to the first, suffix to the last).
    fn expand_double_quoted(&mut self, inner: &[WordPart]) -> io::Result<Vec<String>> {
        let mut chunks: Vec<String> = vec![String::new()];
        let mut saw_at = false;
        for part in inner {
            match part {
                WordPart::Literal(s) | WordPart::SingleQuoted(s) => {
                    chunks.last_mut().unwrap().push_str(s);
                }
                WordPart::DoubleQuoted(nested) => {
                    let sub = self.expand_double_quoted(nested)?;
                    for c in sub {
                        chunks.last_mut().unwrap().push_str(&c);
                    }
                }
                WordPart::Var(name) => {
                    if let Some(v) = self.get_var(name).cloned() {
                        chunks.last_mut().unwrap().push_str(&v);
                    }
                }
                WordPart::Braced(inner) => {
                    let v = self.expand_braced(inner)?;
                    chunks.last_mut().unwrap().push_str(&v);
                }
                WordPart::Special('@') => {
                    saw_at = true;
                    let params = self.positional.clone();
                    if params.is_empty() {
                        // `"$@"` with no positionals expands to nothing.
                        continue;
                    }
                    // First param joins the current chunk; the rest start
                    // new chunks.
                    chunks.last_mut().unwrap().push_str(&params[0]);
                    for p in &params[1..] {
                        chunks.push(p.clone());
                    }
                }
                WordPart::Special('*') => {
                    let joined = self.positional.join(
                        self.ifs()
                            .chars()
                            .next()
                            .map(|c| c.to_string())
                            .unwrap_or_default()
                            .as_str(),
                    );
                    chunks.last_mut().unwrap().push_str(&joined);
                }
                WordPart::Special(c) => {
                    let v = self.special_value(*c);
                    chunks.last_mut().unwrap().push_str(&v);
                }
                WordPart::CmdSubst(text) => {
                    let out = self.run_capture(text)?;
                    chunks.last_mut().unwrap().push_str(&out);
                }
                WordPart::Arith(text) => {
                    let v = eval_arith(text, self)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                    chunks.last_mut().unwrap().push_str(&v.to_string());
                }
            }
        }
        if !saw_at {
            Ok(chunks)
        } else if self.positional.is_empty() && chunks.len() == 1 && chunks[0].is_empty() {
            // Bare `"$@"` with no positionals expands to zero fields.
            Ok(Vec::new())
        } else {
            Ok(chunks)
        }
    }

    /// `~` → `$HOME`; `~user` → that user's home from `/etc/passwd`.
    fn expand_tilde(&self, s: &str) -> String {
        if s == "~" {
            return self
                .get_var("HOME")
                .cloned()
                .unwrap_or_else(|| "~".to_string());
        }
        if let Some(rest) = s.strip_prefix("~/") {
            let home = self.get_var("HOME").cloned().unwrap_or_default();
            return format!("{home}/{rest}");
        }
        let (user, rest) = match s[1..].find('/') {
            Some(idx) => (&s[1..1 + idx], &s[1 + idx..]),
            None => (&s[1..], ""),
        };
        match home_for_user(user) {
            Some(home) => format!("{home}{rest}"),
            None => s.to_string(),
        }
    }

    fn special_value(&self, c: char) -> String {
        match c {
            '?' => self.last_status.to_string(),
            '$' => self.shell_pid.to_string(),
            '!' => self.last_bg_pid.to_string(),
            '#' => self.positional.len().to_string(),
            '0' => self.argv0.clone(),
            '-' => String::new(), // shell options (none tracked in M1)
            '1'..='9' => {
                let idx = (c as usize) - ('0' as usize);
                self.positional.get(idx - 1).cloned().unwrap_or_default()
            }
            _ => String::new(),
        }
    }

    /// `${...}` expansion: `${NAME}`, `${NAME:-word}`, `${NAME-word}`,
    /// `${NAME:=word}`, `${NAME=word}`, `${NAME:?word}`, `${NAME?word}`,
    /// `${NAME:+word}`, `${NAME+word}`, `${#NAME}`,
    /// `${NAME#pat}`, `${NAME##pat}`, `${NAME%pat}`, `${NAME%%pat}`.
    /// `${NAME:offset[:length]}` is not implemented (M2 debt).
    pub fn expand_braced(&mut self, inner: &str) -> io::Result<String> {
        let err = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
        if let Some(rest) = inner.strip_prefix('#') {
            // `${#NAME}` — length; `${#@}` / `${#*}` — positional count.
            if rest == "@" || rest == "*" {
                return Ok(self.positional.len().to_string());
            }
            let name = rest;
            let value = self.get_var(name).cloned().unwrap_or_default();
            return Ok(value.chars().count().to_string());
        }
        // Split NAME from the operator.
        let (name, op_start) = {
            let mut name_end = 0;
            for (i, c) in inner.char_indices() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name_end = i + c.len_utf8();
                } else {
                    break;
                }
            }
            if name_end == 0 && !inner.is_empty() {
                // Single special char, e.g. `${?}`, `${@}`, `${1}`.
                let c = inner.chars().next().unwrap();
                if matches!(c, '?' | '$' | '!' | '#' | '@' | '*' | '-' | '0'..='9') {
                    (inner[..c.len_utf8()].to_string(), c.len_utf8())
                } else {
                    return Err(err(&format!("bad substitution: ${{{inner}}}")));
                }
            } else {
                (inner[..name_end].to_string(), name_end)
            }
        };
        let rest = &inner[op_start..];
        if rest.is_empty() {
            if name.len() == 1
                && matches!(
                    name.chars().next().unwrap(),
                    '?' | '$' | '!' | '#' | '@' | '*' | '-' | '0'..='9'
                )
            {
                return Ok(self.special_value(name.chars().next().unwrap()));
            }
            if let Ok(n) = name.parse::<usize>() {
                return Ok(self
                    .positional
                    .get(n.wrapping_sub(1))
                    .cloned()
                    .unwrap_or_default());
            }
            return Ok(self.get_var(&name).cloned().unwrap_or_default());
        }
        // Operator forms.
        let (op, word_text, colon) = if let Some(w) = rest.strip_prefix(":-") {
            (":-", w, true)
        } else if let Some(w) = rest.strip_prefix('-') {
            ("-", w, false)
        } else if let Some(w) = rest.strip_prefix(":=") {
            (":=", w, true)
        } else if let Some(w) = rest.strip_prefix('=') {
            ("=", w, false)
        } else if let Some(w) = rest.strip_prefix(":?") {
            (":?", w, true)
        } else if let Some(w) = rest.strip_prefix('?') {
            ("?", w, false)
        } else if let Some(w) = rest.strip_prefix(":+") {
            (":+", w, true)
        } else if let Some(w) = rest.strip_prefix('+') {
            ("+", w, false)
        } else if let Some(w) = rest.strip_prefix("##") {
            ("##", w, false)
        } else if let Some(w) = rest.strip_prefix('#') {
            ("#", w, false)
        } else if let Some(w) = rest.strip_prefix("%%") {
            ("%%", w, false)
        } else if let Some(w) = rest.strip_prefix('%') {
            ("%", w, false)
        } else if rest.starts_with(':') {
            return Err(err(&format!(
                "${{{inner}}}: substring expansion is not implemented yet (Phase 3 M2)"
            )));
        } else {
            return Err(err(&format!("bad substitution: ${{{inner}}}")));
        };
        let value = self.get_var(&name).cloned();
        let is_unset_or_empty = |v: &Option<String>, colon: bool| match v {
            None => true,
            Some(s) => colon && s.is_empty(),
        };
        match op {
            ":-" | "-" => {
                if is_unset_or_empty(&value, colon) {
                    self.expand_word_text(word_text)
                } else {
                    Ok(value.unwrap())
                }
            }
            ":=" | "=" => {
                if is_unset_or_empty(&value, colon) {
                    let v = self.expand_word_text(word_text)?;
                    self.set_var(&name, &v, false).map_err(|e| err(&e))?;
                    Ok(v)
                } else {
                    Ok(value.unwrap())
                }
            }
            ":?" | "?" => {
                if is_unset_or_empty(&value, colon) {
                    let msg = if word_text.is_empty() {
                        format!("{name}: parameter null or not set")
                    } else {
                        let w = self.expand_word_text(word_text)?;
                        format!("{name}: {w}")
                    };
                    Err(err(&msg))
                } else {
                    Ok(value.unwrap())
                }
            }
            ":+" | "+" => {
                if is_unset_or_empty(&value, colon) {
                    Ok(String::new())
                } else {
                    self.expand_word_text(word_text)
                }
            }
            "#" | "##" | "%" | "%%" => {
                let value = value.unwrap_or_default();
                let pat = self.expand_word_text(word_text)?;
                Ok(remove_affix(&value, &pat, op))
            }
            _ => unreachable!(),
        }
    }

    /// Expand a raw word string (used for the `word` inside `${...}`).
    fn expand_word_text(&mut self, text: &str) -> io::Result<String> {
        let word = lex_word(text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        self.expand_single(&word)
    }
}

/// Append literal text to the current field. `glob` marks the field as
/// glob-eligible (only for unquoted literals).
fn append_literal(fields: &mut Vec<Field>, text: &str, glob: bool) {
    let last = fields.last_mut().unwrap();
    last.text.push_str(text);
    if glob {
        last.glob = true;
    }
    last.keep_empty = true;
}

/// Append an expansion result to the current field (splittable,
/// not globbed).
fn append_expansion(fields: &mut Vec<Field>, value: &str) {
    let last = fields.last_mut().unwrap();
    last.text.push_str(value);
    last.split = true;
}

/// Append `$@` (unquoted): one field per positional parameter.
fn append_at(fields: &mut Vec<Field>, params: Vec<String>) {
    if params.is_empty() {
        // Unquoted `$@` with no positionals: contributes nothing, and
        // the field vanishes if it has no other content.
        return;
    }
    // First param joins the current field; the rest start new fields.
    let first = fields.last_mut().unwrap();
    first.text.push_str(&params[0]);
    first.split = true;
    for p in &params[1..] {
        fields.push(Field {
            text: p.clone(),
            split: true,
            glob: false,
            keep_empty: false,
        });
    }
}

/// Append double-quoted chunks: the first joins the current field, the
/// rest (from `"$@"`) start new fields. Quoted fields are never split
/// or globbed and are kept even when empty.
fn append_chunks(fields: &mut Vec<Field>, chunks: Vec<String>) {
    if chunks.is_empty() {
        return;
    }
    let first = fields.last_mut().unwrap();
    first.text.push_str(&chunks[0]);
    first.keep_empty = true;
    for c in &chunks[1..] {
        fields.push(Field {
            text: c.clone(),
            split: false,
            glob: false,
            keep_empty: true,
        });
    }
}

/// Split one splittable field on IFS characters. IFS whitespace
/// (space/tab/newline) collapses and trims; other IFS chars delimit
/// strictly (empty pieces between them are kept as empty fields only
/// when the char is non-whitespace — M1 simplifies: empty pieces are
/// dropped, matching the common case).
fn split_field(f: Field, ifs: &str, out: &mut Vec<Field>) {
    let ifs_ws: Vec<char> = ifs
        .chars()
        .filter(|c| matches!(c, ' ' | '\t' | '\n'))
        .collect();
    let mut pieces: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in f.text.chars() {
        if ifs.contains(ch) {
            if !cur.is_empty() {
                pieces.push(std::mem::take(&mut cur));
            } else if !ifs_ws.contains(&ch) {
                // Non-whitespace IFS char: a boundary even between
                // empty fields — keep one empty piece.
                pieces.push(String::new());
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        pieces.push(cur);
    }
    if pieces.is_empty() {
        if f.keep_empty {
            out.push(Field {
                text: String::new(),
                split: false,
                glob: false,
                keep_empty: true,
            });
        }
        return;
    }
    for p in pieces {
        out.push(Field {
            text: p,
            split: false,
            glob: f.glob,
            keep_empty: false,
        });
    }
}

/// `${VAR#pat}` / `${VAR##pat}` / `${VAR%pat}` / `${VAR%%pat}`:
/// remove the shortest (`#`/`%`) or longest (`##`/`%%`) matching
/// affix. `pat` is a glob pattern.
fn remove_affix(value: &str, pat: &str, op: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    match op {
        "#" | "##" => {
            let mut best: Option<usize> = None;
            for end in 0..=chars.len() {
                let prefix: String = chars[..end].iter().collect();
                if glob_match(pat, &prefix) {
                    best = Some(end);
                    if op == "#" {
                        break; // shortest
                    }
                }
            }
            match best {
                Some(end) => chars[end..].iter().collect(),
                None => value.to_string(),
            }
        }
        "%" | "%%" => {
            let mut best: Option<usize> = None;
            for start in (0..=chars.len()).rev() {
                let suffix: String = chars[start..].iter().collect();
                if glob_match(pat, &suffix) {
                    best = Some(start);
                    if op == "%" {
                        break; // shortest
                    }
                }
            }
            match best {
                Some(start) => chars[..start].iter().collect(),
                None => value.to_string(),
            }
        }
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex_word;

    fn shell_with(vars: &[(&str, &str)]) -> Shell {
        let mut sh = Shell::new();
        for (k, v) in vars {
            sh.set_var(k, v, false).unwrap();
        }
        sh
    }

    fn expand(sh: &mut Shell, text: &str) -> Vec<String> {
        let w = lex_word(text).unwrap();
        sh.expand_word(&w).unwrap()
    }

    #[test]
    fn var_and_quoting() {
        let mut sh = shell_with(&[("FOO", "a b"), ("EMPTY", "")]);
        assert_eq!(expand(&mut sh, "$FOO"), vec!["a", "b"]);
        assert_eq!(expand(&mut sh, "\"$FOO\""), vec!["a b"]);
        assert_eq!(expand(&mut sh, "$EMPTY"), Vec::<String>::new());
        assert_eq!(expand(&mut sh, "\"$EMPTY\""), vec![""]);
        assert_eq!(expand(&mut sh, "x${FOO}y"), vec!["xa", "by"]);
    }

    #[test]
    fn braced_forms() {
        let mut sh = shell_with(&[("FOO", "hello"), ("EMPTY", "")]);
        assert_eq!(expand(&mut sh, "${FOO:-def}"), vec!["hello"]);
        assert_eq!(expand(&mut sh, "${UNSET:-def}"), vec!["def"]);
        assert_eq!(expand(&mut sh, "${EMPTY:-def}"), vec!["def"]);
        // `-` without `:` treats set-but-empty as set; the empty
        // unquoted expansion then vanishes (POSIX field splitting).
        assert_eq!(expand(&mut sh, "${EMPTY-def}"), Vec::<String>::new());
        assert_eq!(expand(&mut sh, "\"${EMPTY-def}\""), vec![""]);
        assert_eq!(expand(&mut sh, "${FOO#h*}"), vec!["ello"]);
        assert_eq!(expand(&mut sh, "${FOO%l*}"), vec!["hel"]); // shortest suffix
        assert_eq!(expand(&mut sh, "${FOO%%l*}"), vec!["he"]); // longest suffix
        assert_eq!(expand(&mut sh, "${FOO##*l}"), vec!["o"]);
        assert_eq!(expand(&mut sh, "${#FOO}"), vec!["5"]);
        assert_eq!(expand(&mut sh, "${UNSET:=set}"), vec!["set"]);
        assert_eq!(sh.get_var("UNSET").unwrap(), "set");
    }

    #[test]
    fn special_params() {
        let mut sh = Shell::new();
        sh.positional = vec!["one".to_string(), "two words".to_string()];
        assert_eq!(expand(&mut sh, "$#"), vec!["2"]);
        // Unquoted `$@` expands each positional, then field-splits
        // each one (bash: `printf '<%s>\n' $@` splits "two words").
        assert_eq!(expand(&mut sh, "$@"), vec!["one", "two", "words"]);
        assert_eq!(expand(&mut sh, "\"$@\""), vec!["one", "two words"]);
        assert_eq!(expand(&mut sh, "$*"), vec!["one", "two", "words"]);
    }
}
