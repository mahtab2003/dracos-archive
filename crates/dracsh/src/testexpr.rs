//! `test` / `[` expression evaluation for dracsh.
//!
//! Implements the POSIX primaries used in scripts: `-e -f -d -c -b
//! -p -S -L -h -r -w -x -s -z -n`, string `=` `!=` `<` `>`,
//! integer `-eq -ne -lt -le -gt -ge`, `!`, `-a`, `-o`, `( )`.
//! Precedence: `!` > `-a` > `-o`. Errors return `Err` (exit status 2).

use std::os::unix::fs::{FileTypeExt, MetadataExt};

pub fn eval_test(args: &[String]) -> Result<bool, String> {
    let mut p = TestParser { args, pos: 0 };
    let v = p.parse_or()?;
    if p.pos != args.len() {
        return Err(format!("test: unexpected argument: {}", args[p.pos]));
    }
    Ok(v)
}

struct TestParser<'a> {
    args: &'a [String],
    pos: usize,
}

impl<'a> TestParser<'a> {
    fn peek(&self) -> Option<&str> {
        self.args.get(self.pos).map(|s| s.as_str())
    }

    fn bump(&mut self) -> Option<String> {
        let s = self.args.get(self.pos).cloned();
        if s.is_some() {
            self.pos += 1;
        }
        s
    }

    fn parse_or(&mut self) -> Result<bool, String> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some("-o") {
            self.bump();
            let rhs = self.parse_and()?;
            lhs = lhs || rhs;
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<bool, String> {
        let mut lhs = self.parse_not()?;
        while self.peek() == Some("-a") {
            self.bump();
            let rhs = self.parse_not()?;
            lhs = lhs && rhs;
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<bool, String> {
        if self.peek() == Some("!") {
            self.bump();
            Ok(!self.parse_not()?)
        } else {
            self.parse_primary()
        }
    }

    fn parse_primary(&mut self) -> Result<bool, String> {
        match self.peek() {
            Some("(") => {
                self.bump();
                let v = self.parse_or()?;
                match self.bump() {
                    Some(r) if r == ")" => Ok(v),
                    other => Err(format!("test: expected `)`, got {other:?}")),
                }
            }
            Some(arg) if is_unary_op(arg) => {
                let op = arg.to_string();
                self.bump();
                let operand = self
                    .bump()
                    .ok_or_else(|| format!("test: {op}: argument expected"))?;
                Ok(eval_unary(&op, &operand))
            }
            Some(_) => {
                let lhs = self.bump().unwrap();
                match self.peek() {
                    Some(op) if is_binary_op(op) => {
                        let op = op.to_string();
                        self.bump();
                        let rhs = self
                            .bump()
                            .ok_or_else(|| format!("test: {op}: argument expected"))?;
                        eval_binary(&lhs, &op, &rhs)
                    }
                    _ => Ok(!lhs.is_empty()),
                }
            }
            None => Ok(false),
        }
    }
}

fn is_unary_op(s: &str) -> bool {
    matches!(
        s,
        "-e" | "-f"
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
    )
}

fn is_binary_op(s: &str) -> bool {
    matches!(
        s,
        "=" | "=="
            | "!="
            | "<"
            | ">"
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

/// Unary file/string primaries, shared with `[[ ]]` (test2.rs).
pub(crate) fn eval_unary(op: &str, path: &str) -> bool {
    match op {
        "-z" => path.is_empty(),
        "-n" => !path.is_empty(),
        "-e" => std::fs::metadata(path).is_ok() || std::fs::symlink_metadata(path).is_ok(),
        "-f" => std::fs::metadata(path)
            .map(|m| m.is_file())
            .unwrap_or(false),
        "-d" => std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false),
        "-c" => std::fs::metadata(path)
            .map(|m| m.file_type().is_char_device())
            .unwrap_or(false),
        "-b" => std::fs::metadata(path)
            .map(|m| m.file_type().is_block_device())
            .unwrap_or(false),
        "-p" => std::fs::metadata(path)
            .map(|m| m.file_type().is_fifo())
            .unwrap_or(false),
        "-S" => std::fs::metadata(path)
            .map(|m| m.file_type().is_socket())
            .unwrap_or(false),
        "-L" | "-h" => std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false),
        "-r" => std::fs::metadata(path)
            .map(|m| m.mode() & 0o444 != 0)
            .unwrap_or(false),
        "-w" => std::fs::metadata(path)
            .map(|m| m.mode() & 0o222 != 0)
            .unwrap_or(false),
        "-x" => std::fs::metadata(path)
            .map(|m| m.mode() & 0o111 != 0)
            .unwrap_or(false),
        "-s" => std::fs::metadata(path)
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        _ => false,
    }
}

/// Binary operators, shared with `[[ ]]` (test2.rs). String
/// `=`/`!=`/`<`/`>` are plain comparisons there; `[[ ]]` handles
/// pattern matching and `=~` itself and never calls this for them.
pub(crate) fn eval_binary(lhs: &str, op: &str, rhs: &str) -> Result<bool, String> {
    match op {
        "=" | "==" => Ok(lhs == rhs),
        "!=" => Ok(lhs != rhs),
        "<" => Ok(lhs < rhs),
        ">" => Ok(lhs > rhs),
        "-nt" | "-ot" | "-ef" => {
            let a = std::fs::metadata(lhs);
            let b = std::fs::metadata(rhs);
            Ok(match op {
                "-nt" => match (&a, &b) {
                    (Ok(a), Ok(b)) => a.modified().ok() > b.modified().ok(),
                    (Ok(_), Err(_)) => true,
                    _ => false,
                },
                "-ot" => match (&a, &b) {
                    (Ok(a), Ok(b)) => a.modified().ok() < b.modified().ok(),
                    (Err(_), Ok(_)) => true,
                    _ => false,
                },
                _ => match (&a, &b) {
                    (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
                    _ => false,
                },
            })
        }
        "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
            let a: i64 = lhs
                .trim()
                .parse()
                .map_err(|_| format!("test: integer expression expected: {lhs}"))?;
            let b: i64 = rhs
                .trim()
                .parse()
                .map_err(|_| format!("test: integer expression expected: {rhs}"))?;
            Ok(match op {
                "-eq" => a == b,
                "-ne" => a != b,
                "-lt" => a < b,
                "-le" => a <= b,
                "-gt" => a > b,
                _ => a >= b,
            })
        }
        _ => Err(format!("test: unknown operator: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn test_primaries() {
        assert!(eval_test(&args(&["-d", "/tmp"])).unwrap());
        assert!(eval_test(&args(&["-f", "/etc/passwd"])).unwrap());
        assert!(!eval_test(&args(&["-f", "/tmp"])).unwrap());
        assert!(eval_test(&args(&["-n", "x"])).unwrap());
        assert!(eval_test(&args(&["-z", ""])).unwrap());
        assert!(eval_test(&args(&["a", "=", "a"])).unwrap());
        assert!(eval_test(&args(&["3", "-gt", "2"])).unwrap());
        assert!(eval_test(&args(&["!", "1", "=", "2"])).unwrap());
        assert!(eval_test(&args(&["1", "-eq", "1", "-a", "2", "-eq", "2"])).unwrap());
        assert!(eval_test(&args(&["(", "1", "=", "2", ")", "-o", "x"])).unwrap());
        assert!(eval_test(&args(&["-e", "/etc/passwd"])).unwrap());
        assert!(eval_test(&args(&["-r", "/etc/passwd"])).unwrap());
        assert!(eval_test(&args(&["-s", "/etc/passwd"])).unwrap());
    }
}
