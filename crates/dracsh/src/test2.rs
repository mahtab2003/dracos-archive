//! `[[ ... ]]` conditional expressions for dracsh.
//!
//! Differences from `test` / `[`: no word splitting or globbing of
//! operands, `&&` / `||` / `!` / `( )` as operators, `==` / `!=`
//! with an unquoted right-hand side as a glob pattern, `=~` with a
//! regular expression, and the `-v` (variable set) and `-o` (option
//! set) primaries. Quoted parts of a `=~` pattern are literal, as
//! in bash.

use crate::glob::glob_match_pattern;
use crate::lexer::{Word, WordPart};
use crate::regex::Regex;
use crate::shell::Shell;
use crate::testexpr::{eval_binary, eval_unary};
use std::io;

#[derive(Debug, Clone)]
pub enum Test2Expr {
    Not(Box<Test2Expr>),
    And(Box<Test2Expr>, Box<Test2Expr>),
    Or(Box<Test2Expr>, Box<Test2Expr>),
    Unary(String, Word),
    Binary(Word, String, Word),
    Str(Word),
}

/// Unary operators recognised inside `[[ ]]`.
pub fn is_test2_unary_op(s: &str) -> bool {
    matches!(
        s,
        "-a" | "-e"
            | "-f"
            | "-d"
            | "-c"
            | "-b"
            | "-p"
            | "-S"
            | "-L"
            | "-h"
            | "-r"
            | "-w"
            | "-x"
            | "-s"
            | "-z"
            | "-n"
            | "-v"
            | "-o"
            | "-t"
    )
}

/// Binary operators recognised inside `[[ ]]`.
pub fn is_test2_binary_op(s: &str) -> bool {
    matches!(
        s,
        "=" | "=="
            | "!="
            | "<"
            | ">"
            | "=~"
            | "-eq"
            | "-ne"
            | "-lt"
            | "-le"
            | "-gt"
            | "-ge"
            | "-nt"
            | "-ot"
            | "-ef"
    )
}

pub fn eval_test2(shell: &mut Shell, expr: &Test2Expr) -> io::Result<bool> {
    let err = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    match expr {
        Test2Expr::Not(inner) => Ok(!eval_test2(shell, inner)?),
        Test2Expr::And(l, r) => Ok(eval_test2(shell, l)? && eval_test2(shell, r)?),
        Test2Expr::Or(l, r) => Ok(eval_test2(shell, l)? || eval_test2(shell, r)?),
        Test2Expr::Unary(op, word) => {
            let operand = shell.expand_single(word)?;
            match op.as_str() {
                "-v" => Ok(is_var_set(shell, &operand)),
                "-o" => Ok(is_option_set(shell, &operand)),
                "-t" => {
                    let fd: i32 = operand.trim().parse().unwrap_or(-1);
                    Ok(fd >= 0 && crate::sys::is_tty(fd))
                }
                "-a" => Ok(eval_unary("-e", &operand)),
                _ => Ok(eval_unary(op, &operand)),
            }
        }
        Test2Expr::Str(word) => {
            let v = shell.expand_single(word)?;
            Ok(!v.is_empty())
        }
        Test2Expr::Binary(lhs, op, rhs) => {
            let l = shell.expand_single(lhs)?;
            match op.as_str() {
                "=~" => {
                    let pattern = expand_regex_word(shell, rhs)?;
                    let re = Regex::new(&pattern)
                        .map_err(|e| err(&format!("[[ ... =~ ... ]]: invalid regex: {e}")))?;
                    Ok(re.is_match(&l))
                }
                "=" | "==" | "!=" => {
                    let r = shell.expand_single(rhs)?;
                    let matched = if is_pattern_word(rhs) {
                        glob_match_pattern(&r, &l)
                    } else {
                        l == r
                    };
                    Ok(if op == "!=" { !matched } else { matched })
                }
                _ => {
                    let r = shell.expand_single(rhs)?;
                    eval_binary(&l, op, &r).map_err(|e| err(&e))
                }
            }
        }
    }
}

/// Is the variable (or positional parameter) named `name` set?
fn is_var_set(shell: &Shell, name: &str) -> bool {
    if let Ok(n) = name.parse::<usize>() {
        return n >= 1 && n <= shell.positional.len();
    }
    match name {
        "@" | "*" => !shell.positional.is_empty(),
        _ => shell.get_var(name).is_some(),
    }
}

/// Is the shell option named `name` set? (`set -o` names.)
fn is_option_set(shell: &Shell, name: &str) -> bool {
    match name {
        "errexit" | "e" => shell.opt_errexit,
        "nounset" | "u" => shell.opt_nounset,
        "xtrace" | "x" => shell.opt_xtrace,
        _ => false,
    }
}

/// Does `word` act as a glob pattern on the right-hand side of
/// `==` / `!=`? True when any unquoted part can produce pattern
/// characters: an unquoted literal containing `*?[` or any unquoted
/// expansion (`$VAR`, `$(...)`, …). Quoted parts are literal.
fn is_pattern_word(word: &Word) -> bool {
    for part in &word.parts {
        match part {
            WordPart::Literal(s) => {
                if s.chars().any(|c| matches!(c, '*' | '?' | '[')) {
                    return true;
                }
            }
            WordPart::Var(_)
            | WordPart::Braced(_)
            | WordPart::Special(_)
            | WordPart::CmdSubst(_)
            | WordPart::Arith(_) => return true,
            WordPart::SingleQuoted(_) | WordPart::DoubleQuoted(_) => {}
        }
    }
    false
}

/// Build the regex for the right-hand side of `=~`: unquoted parts
/// are regex text, quoted parts are escaped literals (bash rule).
fn expand_regex_word(shell: &mut Shell, word: &Word) -> io::Result<String> {
    let err = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let mut out = String::new();
    for part in &word.parts {
        match part {
            WordPart::Literal(s) => out.push_str(s),
            WordPart::SingleQuoted(s) => out.push_str(&escape_regex(s)),
            WordPart::DoubleQuoted(inner) => {
                let sub = Word {
                    parts: inner.clone(),
                };
                let v = shell.expand_single(&sub)?;
                out.push_str(&escape_regex(&v));
            }
            other => {
                let sub = Word {
                    parts: vec![other.clone()],
                };
                let v = shell.expand_single(&sub).map_err(|e| err(&e.to_string()))?;
                out.push_str(&v);
            }
        }
    }
    Ok(out)
}

/// Escape regex metacharacters so the text matches literally.
fn escape_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if matches!(
            c,
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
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

    fn w(text: &str) -> Word {
        lex_word(text).unwrap()
    }

    fn eval(sh: &mut Shell, expr: &Test2Expr) -> bool {
        eval_test2(sh, expr).unwrap()
    }

    #[test]
    fn string_ops_and_patterns() {
        let mut sh = shell_with(&[("X", "hello.txt"), ("Y", "hello")]);
        let x = w("$X");
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(x.clone(), "==".to_string(), w("*.txt"))
        ));
        assert!(!eval(
            &mut sh,
            &Test2Expr::Binary(x.clone(), "==".to_string(), w("*.md"))
        ));
        // Quoted RHS is literal.
        assert!(!eval(
            &mut sh,
            &Test2Expr::Binary(x.clone(), "==".to_string(), w("\"*.txt\""))
        ));
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(w("$Y"), "==".to_string(), w("\"hello\""))
        ));
        // Unquoted expansion on the RHS is a pattern.
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(x.clone(), "==".to_string(), w("$Y*"))
        ));
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(x.clone(), "!=".to_string(), w("*.md"))
        ));
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(w("b"), ">".to_string(), w("a"))
        ));
    }

    #[test]
    fn regex_match() {
        let mut sh = shell_with(&[("V", "v1.2.3")]);
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(w("$V"), "=~".to_string(), w("^v[0-9]+\\.[0-9]+"))
        ));
        assert!(!eval(
            &mut sh,
            &Test2Expr::Binary(w("$V"), "=~".to_string(), w("^[0-9]+$"))
        ));
        // Quoted part of the pattern is literal.
        assert!(eval(
            &mut sh,
            &Test2Expr::Binary(w("$V"), "=~".to_string(), w("\"v1.\"[0-9]"))
        ));
        assert!(!eval(
            &mut sh,
            &Test2Expr::Binary(w("$V"), "=~".to_string(), w("\"v1x\""))
        ));
    }

    #[test]
    fn unary_and_logic() {
        let mut sh = shell_with(&[("SET", "x")]);
        assert!(eval(&mut sh, &Test2Expr::Unary("-v".to_string(), w("SET"))));
        assert!(!eval(
            &mut sh,
            &Test2Expr::Unary("-v".to_string(), w("NOPE"))
        ));
        assert!(eval(
            &mut sh,
            &Test2Expr::Unary("-d".to_string(), w("/tmp"))
        ));
        assert!(eval(
            &mut sh,
            &Test2Expr::Not(Box::new(Test2Expr::Unary("-f".to_string(), w("/tmp"))))
        ));
        let and = Test2Expr::And(
            Box::new(Test2Expr::Str(w("$SET"))),
            Box::new(Test2Expr::Unary("-v".to_string(), w("SET"))),
        );
        assert!(eval(&mut sh, &and));
        sh.opt_errexit = true;
        assert!(eval(
            &mut sh,
            &Test2Expr::Unary("-o".to_string(), w("errexit"))
        ));
        assert!(!eval(
            &mut sh,
            &Test2Expr::Unary("-o".to_string(), w("nounset"))
        ));
    }
}
