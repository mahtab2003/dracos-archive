//! dracsh lexer — turns input text into tokens.
//!
//! A word is a list of `WordPart`s so expansion can tell quoted from
//! unquoted text: only unquoted literal parts are globbed or
//! field-split, and only unquoted expansions are field-split.
//! `!` is negation only when followed by whitespace; `#` starts a
//! comment only at a word boundary; `2>file` io-numbers are lexed as
//! `Token::Fd` so the parser can attach them to the redirect.

#[derive(Debug, Clone, PartialEq)]
pub enum WordPart {
    /// Unquoted literal text (glob + field-split eligible).
    Literal(String),
    /// `'...'` — no expansion of any kind.
    SingleQuoted(String),
    /// `"..."` — expansions inside, no glob, no field splitting.
    DoubleQuoted(Vec<WordPart>),
    /// `$NAME`.
    Var(String),
    /// `${...}` — raw inner text; expansion semantics live in expand.rs.
    Braced(String),
    /// `$?` `$$` `$!` `$#` `$@` `$*` `$0`–`$9` `$-`.
    Special(char),
    /// `$(...)` or `` `...` `` — raw inner text.
    CmdSubst(String),
    /// `$((...))` — raw inner text.
    Arith(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub parts: Vec<WordPart>,
}

impl Word {
    pub fn literal(text: &str) -> Word {
        Word {
            parts: vec![WordPart::Literal(text.to_string())],
        }
    }

    /// The word as plain text when it is a single unquoted literal, else
    /// `None`. Used for command names, redirect targets and assignments.
    pub fn as_literal(&self) -> Option<&str> {
        if self.parts.len() == 1 {
            if let WordPart::Literal(s) = &self.parts[0] {
                return Some(s);
            }
        }
        None
    }

    /// Reconstruct an approximate source form of the word, for error
    /// messages (e.g. `f{1,2}.txt: ambiguous redirect`).
    pub fn display(&self) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                WordPart::Literal(s) => out.push_str(s),
                WordPart::SingleQuoted(s) => {
                    out.push('\'');
                    out.push_str(s);
                    out.push('\'');
                }
                WordPart::DoubleQuoted(inner) => {
                    out.push('"');
                    out.push_str(
                        &Word {
                            parts: inner.clone(),
                        }
                        .display(),
                    );
                    out.push('"');
                }
                WordPart::Var(name) => {
                    out.push('$');
                    out.push_str(name);
                }
                WordPart::Braced(inner) => {
                    out.push_str("${");
                    out.push_str(inner);
                    out.push('}');
                }
                WordPart::Special(c) => {
                    out.push('$');
                    out.push(*c);
                }
                WordPart::CmdSubst(text) => {
                    out.push_str("$(");
                    out.push_str(text);
                    out.push(')');
                }
                WordPart::Arith(text) => {
                    out.push_str("$((");
                    out.push_str(text);
                    out.push_str("))");
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Word(Word),
    Pipe,
    PipePipe,
    AmpAmp,
    Semi,
    Amp,
    Newline,
    Less,
    Greater,
    GreaterGreater,
    LessAmp,
    GreaterAmp,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Bang,
    /// io-number directly before a redirect, e.g. the `2` in `2>file`.
    Fd(i32),
    Eof,
}

/// Lex error. `Unterminated` is separate so the REPL can read a
/// continuation line (PS2) instead of failing the command.
#[derive(Debug, Clone, PartialEq)]
pub enum LexError {
    Unterminated(String),
    Message(String),
}

impl std::fmt::Display for LexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LexError::Unterminated(what) => write!(f, "unterminated {what}"),
            LexError::Message(msg) => write!(f, "{msg}"),
        }
    }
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

    fn peek2(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    /// Scan a balanced `open`/`close` pair starting just after the open
    /// char, honouring quotes and `\` escapes. Returns the inner text.
    fn scan_balanced(&mut self, open: char, close: char) -> Result<String, LexError> {
        let mut depth = 1usize;
        let mut out = String::new();
        let mut in_squote = false;
        let mut in_dquote = false;
        let mut esc = false;
        loop {
            let Some(c) = self.bump() else {
                return Err(LexError::Unterminated(format!("{open}...{close}")));
            };
            if esc {
                out.push(c);
                esc = false;
                continue;
            }
            if c == '\\' && !in_squote {
                esc = true;
                out.push(c);
                continue;
            }
            if c == '\'' && !in_dquote {
                in_squote = !in_squote;
                out.push(c);
                continue;
            }
            if c == '"' && !in_squote {
                in_dquote = !in_dquote;
                out.push(c);
                continue;
            }
            if !in_squote && !in_dquote {
                if c == open {
                    depth += 1;
                } else if c == close {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                }
            }
            out.push(c);
        }
    }

    /// Scan `` `...` `` starting just after the opening backquote.
    fn scan_backquote(&mut self) -> Result<String, LexError> {
        let mut out = String::new();
        loop {
            let Some(c) = self.bump() else {
                return Err(LexError::Unterminated("backquote".to_string()));
            };
            if c == '\\' {
                if let Some(n) = self.peek() {
                    // Inside backquotes `\` keeps its meaning only before
                    // `$`, `` ` `` and `\`; keep both chars and let the
                    // inner parse decide.
                    out.push(c);
                    out.push(n);
                    self.bump();
                    continue;
                }
                out.push(c);
                continue;
            }
            if c == '`' {
                return Ok(out);
            }
            out.push(c);
        }
    }

    /// Scan a `$...` expansion. The `$` has been consumed. Pushes the
    /// resulting part onto `parts` (or a literal `$` onto `lit` when the
    /// next char cannot start an expansion).
    fn scan_dollar(&mut self, parts: &mut Vec<WordPart>, lit: &mut String) -> Result<(), LexError> {
        match self.peek() {
            Some('{') => {
                self.bump();
                let inner = self.scan_balanced('{', '}')?;
                flush_lit(parts, lit);
                parts.push(WordPart::Braced(inner));
            }
            Some('(') => {
                self.bump();
                if self.peek() == Some('(') {
                    self.bump();
                    let inner = self.scan_balanced('(', ')')?;
                    // `$((...))` closes with TWO parens: one closes the
                    // inner `(` counted by scan_balanced, the second
                    // closes the outer `$(`.
                    match self.bump() {
                        Some(')') => {}
                        _ => {
                            return Err(LexError::Unterminated("$((...))".to_string()));
                        }
                    }
                    flush_lit(parts, lit);
                    parts.push(WordPart::Arith(inner));
                } else {
                    let inner = self.scan_balanced('(', ')')?;
                    flush_lit(parts, lit);
                    parts.push(WordPart::CmdSubst(inner));
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        name.push(c);
                        self.bump();
                    } else {
                        break;
                    }
                }
                flush_lit(parts, lit);
                parts.push(WordPart::Var(name));
            }
            Some(c) if matches!(c, '?' | '$' | '!' | '#' | '@' | '*' | '-' | '0'..='9') => {
                self.bump();
                flush_lit(parts, lit);
                parts.push(WordPart::Special(c));
            }
            _ => {
                // `$` followed by anything else is a literal dollar.
                lit.push('$');
            }
        }
        Ok(())
    }

    /// Scan `'...'` starting just after the opening quote.
    fn scan_single_quoted(&mut self) -> Result<String, LexError> {
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(LexError::Unterminated("single quote".to_string())),
                Some('\'') => return Ok(out),
                Some(c) => out.push(c),
            }
        }
    }

    /// Scan `"..."` starting just after the opening quote, returning the
    /// inner parts (expansions inside double quotes are live).
    fn scan_double_quoted(&mut self) -> Result<Vec<WordPart>, LexError> {
        let mut parts: Vec<WordPart> = Vec::new();
        let mut lit = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(LexError::Unterminated("double quote".to_string()));
            };
            match c {
                '"' => {
                    self.bump();
                    break;
                }
                '\\' => {
                    self.bump();
                    match self.peek() {
                        Some(n @ ('$' | '`' | '"' | '\\')) => {
                            lit.push(n);
                            self.bump();
                        }
                        Some('\n') => {
                            self.bump(); // line continuation
                        }
                        Some(n) => {
                            lit.push('\\');
                            lit.push(n);
                            self.bump();
                        }
                        None => lit.push('\\'),
                    }
                }
                '$' => {
                    self.bump();
                    self.scan_dollar(&mut parts, &mut lit)?;
                }
                '`' => {
                    self.bump();
                    let inner = self.scan_backquote()?;
                    flush_lit(&mut parts, &mut lit);
                    parts.push(WordPart::CmdSubst(inner));
                }
                _ => {
                    lit.push(c);
                    self.bump();
                }
            }
        }
        flush_lit(&mut parts, &mut lit);
        Ok(parts)
    }

    /// Scan one word starting at the current position (the current char
    /// is known to start a word). Returns `Token::Fd` when the word is
    /// just digits directly before a `<`/`>` redirect.
    fn scan_word(&mut self) -> Result<Token, LexError> {
        let mut parts: Vec<WordPart> = Vec::new();
        let mut lit = String::new();
        loop {
            let Some(c) = self.peek() else {
                break;
            };
            match c {
                ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' => break,
                '<' | '>' => {
                    // `2>file`: a word of only digits directly before a
                    // redirect is an io-number, not an argument.
                    if parts.is_empty()
                        && !lit.is_empty()
                        && lit.chars().all(|d| d.is_ascii_digit())
                    {
                        let n: i32 = lit.parse().unwrap_or(0);
                        return Ok(Token::Fd(n));
                    }
                    break;
                }
                '\'' => {
                    self.bump();
                    let s = self.scan_single_quoted()?;
                    flush_lit(&mut parts, &mut lit);
                    parts.push(WordPart::SingleQuoted(s));
                }
                '"' => {
                    self.bump();
                    let inner = self.scan_double_quoted()?;
                    flush_lit(&mut parts, &mut lit);
                    parts.push(WordPart::DoubleQuoted(inner));
                }
                '\\' => {
                    self.bump();
                    match self.bump() {
                        Some('\n') => {} // line continuation
                        Some(n) => lit.push(n),
                        None => lit.push('\\'),
                    }
                }
                '$' => {
                    self.bump();
                    self.scan_dollar(&mut parts, &mut lit)?;
                }
                '`' => {
                    self.bump();
                    let inner = self.scan_backquote()?;
                    flush_lit(&mut parts, &mut lit);
                    parts.push(WordPart::CmdSubst(inner));
                }
                _ => {
                    lit.push(c);
                    self.bump();
                }
            }
        }
        flush_lit(&mut parts, &mut lit);
        Ok(Token::Word(Word { parts }))
    }

    fn next_token(&mut self) -> Result<Token, LexError> {
        loop {
            // Skip blanks (newlines are significant tokens).
            while matches!(self.peek(), Some(' ') | Some('\t')) {
                self.bump();
            }
            // Line continuation outside a word.
            if self.peek() == Some('\\') && self.peek2() == Some('\n') {
                self.bump();
                self.bump();
                continue;
            }
            // Comment at a word boundary: `#` to end of line.
            if self.peek() == Some('#') {
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        break;
                    }
                    self.bump();
                }
                continue;
            }
            break;
        }
        let Some(c) = self.peek() else {
            return Ok(Token::Eof);
        };
        match c {
            '\n' => {
                self.bump();
                Ok(Token::Newline)
            }
            ';' => {
                self.bump();
                Ok(Token::Semi)
            }
            '&' => {
                self.bump();
                if self.peek() == Some('&') {
                    self.bump();
                    Ok(Token::AmpAmp)
                } else {
                    Ok(Token::Amp)
                }
            }
            '|' => {
                self.bump();
                if self.peek() == Some('|') {
                    self.bump();
                    Ok(Token::PipePipe)
                } else {
                    Ok(Token::Pipe)
                }
            }
            '<' => {
                self.bump();
                match self.peek() {
                    Some('<') => Err(LexError::Message(
                        "heredoc (<<) is not implemented yet (Phase 3 M2)".to_string(),
                    )),
                    Some('&') => {
                        self.bump();
                        Ok(Token::LessAmp)
                    }
                    Some('>') => Err(LexError::Message(
                        "<> (read/write redirect) is not implemented yet".to_string(),
                    )),
                    _ => Ok(Token::Less),
                }
            }
            '>' => {
                self.bump();
                match self.peek() {
                    Some('>') => {
                        self.bump();
                        Ok(Token::GreaterGreater)
                    }
                    Some('&') => {
                        self.bump();
                        Ok(Token::GreaterAmp)
                    }
                    Some('|') => {
                        self.bump();
                        Ok(Token::Greater) // `>|` = `>` (noclobber override)
                    }
                    _ => Ok(Token::Greater),
                }
            }
            '(' => {
                self.bump();
                Ok(Token::LParen)
            }
            ')' => {
                self.bump();
                Ok(Token::RParen)
            }
            '{' => {
                // `{` is a group opener only as a standalone word.
                if matches!(
                    self.peek2(),
                    None | Some(' ') | Some('\t') | Some('\n') | Some(';')
                ) {
                    self.bump();
                    Ok(Token::LBrace)
                } else {
                    self.scan_word()
                }
            }
            '}' => {
                // `}` closes a group only as a standalone word.
                if matches!(
                    self.peek2(),
                    None | Some(' ') | Some('\t') | Some('\n') | Some(';') | Some(')')
                ) {
                    self.bump();
                    Ok(Token::RBrace)
                } else {
                    self.scan_word()
                }
            }
            '!' => {
                // `!` negates a pipeline only when followed by whitespace.
                if matches!(
                    self.peek2(),
                    None | Some(' ') | Some('\t') | Some('\n') | Some(';')
                ) {
                    self.bump();
                    Ok(Token::Bang)
                } else {
                    self.scan_word()
                }
            }
            _ => self.scan_word(),
        }
    }
}

fn flush_lit(parts: &mut Vec<WordPart>, lit: &mut String) {
    if !lit.is_empty() {
        parts.push(WordPart::Literal(std::mem::take(lit)));
    }
}

/// Lex `input` into a token stream (ending with `Token::Eof`).
pub fn lex(input: &str) -> Result<Vec<Token>, LexError> {
    let mut lx = Lexer::new(input);
    let mut tokens = Vec::new();
    loop {
        let t = lx.next_token()?;
        let done = t == Token::Eof;
        tokens.push(t);
        if done {
            return Ok(tokens);
        }
    }
}

/// Lex `input` expecting exactly one word (used for `${...}` inner words
/// and `eval`-style re-parsing).
pub fn lex_word(input: &str) -> Result<Word, LexError> {
    let tokens = lex(input)?;
    match tokens.as_slice() {
        [Token::Word(w), Token::Eof] => Ok(w.clone()),
        [Token::Eof] => Ok(Word { parts: vec![] }),
        _ => Err(LexError::Message(format!(
            "expected a single word, got: {input}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word_tokens(input: &str) -> Vec<Token> {
        lex(input).unwrap()
    }

    #[test]
    fn simple_words_and_operators() {
        assert_eq!(
            word_tokens("echo hi; ls | cat"),
            vec![
                Token::Word(Word::literal("echo")),
                Token::Word(Word::literal("hi")),
                Token::Semi,
                Token::Word(Word::literal("ls")),
                Token::Pipe,
                Token::Word(Word::literal("cat")),
                Token::Eof,
            ]
        );
    }

    #[test]
    fn quotes_and_vars() {
        let toks = word_tokens("echo \"a $X\" 'b $Y' $Z");
        assert_eq!(toks.len(), 5); // echo, "a $X", 'b $Y', $Z, Eof
        if let Token::Word(w) = &toks[1] {
            // One part: the double-quoted span; its inner parts expand.
            assert_eq!(w.parts.len(), 1);
            assert_eq!(
                w.parts[0],
                WordPart::DoubleQuoted(vec![
                    WordPart::Literal("a ".to_string()),
                    WordPart::Var("X".to_string()),
                ])
            );
        } else {
            panic!("expected word");
        }
        if let Token::Word(w) = &toks[2] {
            assert_eq!(w.parts, vec![WordPart::SingleQuoted("b $Y".to_string())]);
        }
        if let Token::Word(w) = &toks[3] {
            assert_eq!(w.parts, vec![WordPart::Var("Z".to_string())]);
        }
    }

    #[test]
    fn io_number_and_redirects() {
        let toks = word_tokens("cmd 2>err >>log <in");
        assert!(matches!(toks[1], Token::Fd(2)));
        assert_eq!(toks[2], Token::Greater);
        assert_eq!(toks[4], Token::GreaterGreater);
        assert_eq!(toks[6], Token::Less);
    }

    #[test]
    fn bang_and_braces() {
        let toks = word_tokens("! false; { echo hi; }");
        assert_eq!(toks[0], Token::Bang);
        assert_eq!(toks[3], Token::LBrace);
        assert_eq!(toks[7], Token::RBrace);
        // `!echo` is a word, not negation.
        let toks = word_tokens("!echo hi");
        assert!(matches!(toks[0], Token::Word(_)));
    }

    #[test]
    fn cmdsubst_and_arith() {
        let toks = word_tokens("echo $(date) $((1+2)) `whoami`");
        if let Token::Word(w) = &toks[1] {
            assert_eq!(w.parts, vec![WordPart::CmdSubst("date".to_string())]);
        } else {
            panic!("expected word");
        }
        if let Token::Word(w) = &toks[2] {
            assert_eq!(w.parts, vec![WordPart::Arith("1+2".to_string())]);
        } else {
            panic!("expected word");
        }
        if let Token::Word(w) = &toks[3] {
            assert_eq!(w.parts, vec![WordPart::CmdSubst("whoami".to_string())]);
        } else {
            panic!("expected word");
        }
    }

    #[test]
    fn unterminated_quote_is_terminated_error() {
        assert!(matches!(lex("echo \"abc"), Err(LexError::Unterminated(_))));
        assert!(matches!(lex("echo $(date"), Err(LexError::Unterminated(_))));
    }

    #[test]
    fn comments_only_at_word_boundary() {
        let toks = word_tokens("echo a#b # comment\necho b");
        // a#b is one word; "# comment" is skipped; newline separates.
        assert_eq!(toks[1], Token::Word(Word::literal("a#b")));
        assert_eq!(toks[2], Token::Newline);
    }
}
