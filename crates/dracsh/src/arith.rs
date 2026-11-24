//! `$((...))` arithmetic for dracsh.
//!
//! Integer arithmetic with `+ - * / % ( )`, unary `- + ! ~`,
//! comparisons `== != < <= > >=`, `&& ||`, bitwise `& | ^ << >>` and
//! the ternary `?:`. Operands are decimal, `0x` hex or leading-`0`
//! octal numbers, `$VAR`, or bare variable names (unset variables are
//! 0, as in POSIX shells). Division by zero is an error.

use crate::shell::Shell;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(i64),
    Name(String),
    Op(&'static str),
    LParen,
    RParen,
    Question,
    Colon,
    Eof,
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
}

impl Lexer {
    fn new(input: &str) -> Lexer {
        Lexer {
            chars: input.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn next_token(&mut self) -> Result<(Tok, usize, usize), String> {
        // Token spans are char positions in the input; every token
        // the lexer can produce is ASCII, so they double as byte
        // positions for slicing the source expression.
        let start = self.pos;
        let tok = self.next_token_inner()?;
        Ok((tok, start, self.pos))
    }

    fn next_token_inner(&mut self) -> Result<Tok, String> {
        while matches!(self.peek(), Some(' ') | Some('\t') | Some('\n')) {
            self.bump();
        }
        let Some(c) = self.peek() else {
            return Ok(Tok::Eof);
        };
        if c.is_ascii_digit() {
            let mut text = String::new();
            while let Some(d) = self.peek() {
                if d.is_ascii_alphanumeric() {
                    text.push(d);
                    self.bump();
                } else {
                    break;
                }
            }
            let value = if let Some(hex) =
                text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))
            {
                i64::from_str_radix(hex, 16).map_err(|_| format!("invalid hex number: {text}"))?
            } else if text.len() > 1 && text.starts_with('0') {
                i64::from_str_radix(&text, 8)
                    .map_err(|_| format!("invalid octal number: {text}"))?
            } else {
                text.parse::<i64>()
                    .map_err(|_| format!("invalid number: {text}"))?
            };
            return Ok(Tok::Num(value));
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut name = String::new();
            while let Some(d) = self.peek() {
                if d.is_ascii_alphanumeric() || d == '_' {
                    name.push(d);
                    self.bump();
                } else {
                    break;
                }
            }
            return Ok(Tok::Name(name));
        }
        if c == '$' {
            self.bump();
            match self.peek() {
                Some(n) if n.is_ascii_alphabetic() || n == '_' => {
                    let mut name = String::new();
                    while let Some(d) = self.peek() {
                        if d.is_ascii_alphanumeric() || d == '_' {
                            name.push(d);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    return Ok(Tok::Name(name));
                }
                Some(n) if n.is_ascii_digit() => {
                    self.bump();
                    return Ok(Tok::Name(n.to_string()));
                }
                _ => return Err("`$` must be followed by a variable name in $((...))".to_string()),
            }
        }
        self.bump();
        let two = |second: char, op: &'static str, lx: &mut Lexer| -> Result<Tok, String> {
            if lx.peek() == Some(second) {
                lx.bump();
                Ok(Tok::Op(op))
            } else {
                Ok(Tok::Op(match op {
                    "<<" => "<",
                    ">>" => ">",
                    "&&" => "&",
                    "||" => "|",
                    "==" => "=",
                    _ => op,
                }))
            }
        };
        match c {
            '(' => Ok(Tok::LParen),
            ')' => Ok(Tok::RParen),
            '?' => Ok(Tok::Question),
            ':' => Ok(Tok::Colon),
            '+' => Ok(Tok::Op("+")),
            '-' => Ok(Tok::Op("-")),
            '*' => Ok(Tok::Op("*")),
            '/' => Ok(Tok::Op("/")),
            '%' => Ok(Tok::Op("%")),
            '~' => Ok(Tok::Op("~")),
            '!' => {
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(Tok::Op("!="))
                } else {
                    Ok(Tok::Op("!"))
                }
            }
            '<' => two('<', "<<", self),
            '>' => two('>', ">>", self),
            '=' => two('=', "==", self),
            '&' => two('&', "&&", self),
            '|' => two('|', "||", self),
            '^' => Ok(Tok::Op("^")),
            _ => Err(format!("unexpected character in arithmetic: `{c}`")),
        }
    }
}

struct Parser<'a> {
    tokens: Vec<(Tok, usize, usize)>,
    pos: usize,
    shell: &'a Shell,
    /// The source expression, for error messages (bash reports the
    /// whole expression plus the offending token's text).
    src: &'a str,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        self.tokens.get(self.pos).map(|t| &t.0).unwrap_or(&Tok::Eof)
    }

    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    /// Source text of the tokens consumed from `from` (inclusive) to
    /// `self.pos` (exclusive).
    fn span_text(&self, from: usize) -> &'a str {
        let start = self.tokens.get(from).map(|t| t.1).unwrap_or(0);
        let end = self
            .tokens
            .get(self.pos.saturating_sub(1))
            .map(|t| t.2)
            .unwrap_or(start);
        &self.src[start..end]
    }

    fn expect(&mut self, tok: &Tok) -> Result<(), String> {
        if self.peek() == tok {
            self.bump();
            Ok(())
        } else {
            Err(format!("expected {tok:?} in arithmetic expression"))
        }
    }

    fn value_of(&self, name: &str) -> i64 {
        match name {
            "?" => self.shell.last_status as i64,
            "$" => self.shell.shell_pid as i64,
            "!" => self.shell.last_bg_pid as i64,
            "#" => self.shell.positional.len() as i64,
            n if n.len() == 1 && n.chars().next().unwrap().is_ascii_digit() => {
                let idx = n.parse::<usize>().unwrap();
                self.shell
                    .positional
                    .get(idx.wrapping_sub(1))
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0)
            }
            _ => self
                .shell
                .get_var(name)
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(0),
        }
    }

    /// ternary (lowest precedence)
    fn parse_expr(&mut self) -> Result<i64, String> {
        let cond = self.parse_or()?;
        if *self.peek() == Tok::Question {
            self.bump();
            let yes = self.parse_expr()?;
            self.expect(&Tok::Colon)?;
            let no = self.parse_expr()?;
            return Ok(if cond != 0 { yes } else { no });
        }
        Ok(cond)
    }

    fn parse_or(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_and()?;
        while *self.peek() == Tok::Op("||") {
            self.bump();
            let rhs = self.parse_and()?;
            lhs = if lhs != 0 || rhs != 0 { 1 } else { 0 };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_bitor()?;
        while *self.peek() == Tok::Op("&&") {
            self.bump();
            let rhs = self.parse_bitor()?;
            lhs = if lhs != 0 && rhs != 0 { 1 } else { 0 };
        }
        Ok(lhs)
    }

    fn parse_bitor(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_bitxor()?;
        while *self.peek() == Tok::Op("|") {
            self.bump();
            lhs |= self.parse_bitxor()?;
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_bitand()?;
        while *self.peek() == Tok::Op("^") {
            self.bump();
            lhs ^= self.parse_bitand()?;
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_equality()?;
        while *self.peek() == Tok::Op("&") {
            self.bump();
            lhs &= self.parse_equality()?;
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Tok::Op("==") => "==",
                Tok::Op("!=") => "!=",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_relational()?;
            lhs = if op == "==" {
                (lhs == rhs) as i64
            } else {
                (lhs != rhs) as i64
            };
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_shift()?;
        loop {
            let op = match self.peek() {
                Tok::Op("<") => "<",
                Tok::Op(">") => ">",
                Tok::Op("<=") => "<=",
                Tok::Op(">=") => ">=",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_shift()?;
            lhs = match op {
                "<" => (lhs < rhs) as i64,
                ">" => (lhs > rhs) as i64,
                "<=" => (lhs <= rhs) as i64,
                _ => (lhs >= rhs) as i64,
            };
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Tok::Op("<<") => "<<",
                Tok::Op(">>") => ">>",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_add()?;
            lhs = if op == "<<" {
                lhs.wrapping_shl(rhs as u32)
            } else {
                lhs.wrapping_shr(rhs as u32)
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Tok::Op("+") => "+",
                Tok::Op("-") => "-",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul()?;
            lhs = if op == "+" {
                lhs.wrapping_add(rhs)
            } else {
                lhs.wrapping_sub(rhs)
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Tok::Op("*") => "*",
                Tok::Op("/") => "/",
                Tok::Op("%") => "%",
                _ => break,
            };
            self.bump();
            let rhs_start = self.pos;
            let rhs = self.parse_unary()?;
            lhs = match op {
                "*" => lhs.wrapping_mul(rhs),
                "/" => {
                    if rhs == 0 {
                        return Err(self.div_zero_error(rhs_start));
                    }
                    lhs / rhs
                }
                _ => {
                    if rhs == 0 {
                        return Err(self.div_zero_error(rhs_start));
                    }
                    lhs % rhs
                }
            };
        }
        Ok(lhs)
    }

    /// bash's message for division/modulo by zero: the whole
    /// expression, then the divisor's source text as the error token
    /// (e.g. `10/(5-5): division by 0 (error token is "(5-5)")`).
    fn div_zero_error(&self, rhs_start: usize) -> String {
        let token = self.span_text(rhs_start);
        format!("{}: division by 0 (error token is \"{token}\")", self.src)
    }

    fn parse_unary(&mut self) -> Result<i64, String> {
        match self.peek().clone() {
            Tok::Op("-") => {
                self.bump();
                Ok(-self.parse_unary()?)
            }
            Tok::Op("+") => {
                self.bump();
                self.parse_unary()
            }
            Tok::Op("!") => {
                self.bump();
                Ok((self.parse_unary()? == 0) as i64)
            }
            Tok::Op("~") => {
                self.bump();
                Ok(!self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<i64, String> {
        match self.bump() {
            Tok::Num(n) => Ok(n),
            Tok::Name(name) => Ok(self.value_of(&name)),
            Tok::LParen => {
                let v = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(v)
            }
            other => Err(format!("unexpected token in arithmetic: {other:?}")),
        }
    }
}

/// Evaluate `$((...))` and return the decimal result.
pub fn eval_arith(expr: &str, shell: &Shell) -> Result<i64, String> {
    let mut lx = Lexer::new(expr);
    let mut tokens = Vec::new();
    loop {
        let (t, start, end) = lx.next_token()?;
        let done = t == Tok::Eof;
        tokens.push((t, start, end));
        if done {
            break;
        }
    }
    // The lexer above never produces "<=" / ">=" as single tokens
    // (they come out as "<" then "="); normalise them here, merging
    // the two tokens' spans.
    let mut norm: Vec<(Tok, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if i + 1 < tokens.len() {
            if tokens[i].0 == Tok::Op("<") && tokens[i + 1].0 == Tok::Op("=") {
                norm.push((Tok::Op("<="), tokens[i].1, tokens[i + 1].2));
                i += 2;
                continue;
            }
            if tokens[i].0 == Tok::Op(">") && tokens[i + 1].0 == Tok::Op("=") {
                norm.push((Tok::Op(">="), tokens[i].1, tokens[i + 1].2));
                i += 2;
                continue;
            }
        }
        norm.push(tokens[i].clone());
        i += 1;
    }
    let mut p = Parser {
        tokens: norm,
        pos: 0,
        shell,
        src: expr,
    };
    let v = p.parse_expr()?;
    if *p.peek() != Tok::Eof {
        return Err(format!("unexpected trailing input in $((...)): `{expr}`"));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn eval(expr: &str) -> i64 {
        let mut sh = Shell::new();
        sh.set_var("X", "10", false).unwrap();
        eval_arith(expr, &sh).unwrap()
    }

    #[test]
    fn arithmetic_basics() {
        assert_eq!(eval("2+3*4"), 14);
        assert_eq!(eval("(2+3)*4"), 20);
        assert_eq!(eval("10/3"), 3);
        assert_eq!(eval("10%3"), 1);
        assert_eq!(eval("$X + 5"), 15);
        assert_eq!(eval("X * 2"), 20);
        assert_eq!(eval("1<<4"), 16);
        assert_eq!(eval("5 > 3 ? 7 : 9"), 7);
        assert_eq!(eval("0x10 + 010"), 24);
        assert_eq!(eval("2==2 && 3!=4"), 1);
        assert_eq!(eval("-5 + 3"), -2);
        assert_eq!(eval("!0"), 1);
    }

    #[test]
    fn division_by_zero_errors() {
        let sh = Shell::new();
        assert!(eval_arith("1/0", &sh).is_err());
        // bash's message: whole expression + divisor's source text.
        assert_eq!(
            eval_arith("1/0", &sh).unwrap_err(),
            "1/0: division by 0 (error token is \"0\")"
        );
        assert_eq!(
            eval_arith("10/(5-5)", &sh).unwrap_err(),
            "10/(5-5): division by 0 (error token is \"(5-5)\")"
        );
        assert_eq!(
            eval_arith("10%0", &sh).unwrap_err(),
            "10%0: division by 0 (error token is \"0\")"
        );
    }
}
