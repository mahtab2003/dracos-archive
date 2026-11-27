//! dracsh parser — token stream into the command AST.
//!
//! Grammar (M2: control flow + functions + `[[ ]]`):
//! ```text
//! list      := and_or ((';' | '&' | '\n') and_or)* [terminator]
//! and_or    := pipeline (('&&' | '||') pipeline)*
//! pipeline  := ['!'] command ('|' command)*
//! command   := simple | '(' list ')' | '{' list '}' | if | for
//!              | while | until | case | select | function-def
//!              | '[[' test2 ']]'
//!              [redirects]
//! simple    := (NAME=word | word | redirect)+
//! redirect  := [n] ('<' | '>' | '>>' | '>&' | '<&' | '<<' | '<<-'
//!              | '<<<') word
//! select    := 'select' NAME ['in' word...] (';' | '\n') 'do' list 'done'
//! if        := 'if' list 'then' list ['elif' list 'then' list]*
//!              ['else' list] 'fi'
//! for       := 'for' NAME ['in' word...] (';' | '\n') 'do' list 'done'
//! while     := ('while' | 'until') list 'do' list 'done'
//! case      := 'case' word 'in' [ '(' ] pattern ('|' pattern)* ')'
//!              list ';;' ... 'esac'
//! function  := NAME '(' ')' compound | 'function' NAME ['(' ')'] compound
//! test2     := '[[' expr ']]'  (see test2.rs for the expression grammar)
//! ```

use crate::lexer::{lex, HeredocBody, Token, Word, WordPart};
use crate::test2::Test2Expr;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum RedirKind {
    Input,
    Output,
    Append,
    /// `<&` — duplicate an fd for input.
    DupIn,
    /// `>&` — duplicate an fd for output.
    DupOut,
    /// `<<` / `<<-` — heredoc: `body` is the collected text,
    /// `quoted` means the delimiter was quoted (no expansion).
    Heredoc {
        body: String,
        quoted: bool,
    },
    /// `<<<` — herestring: `target` is expanded, a newline appended.
    Herestring,
}

#[derive(Debug, Clone)]
pub struct Redirect {
    pub fd: i32,
    pub kind: RedirKind,
    pub target: Word,
}

#[derive(Debug, Clone)]
pub enum CommandKind {
    Simple {
        assignments: Vec<(String, Word)>,
        argv: Vec<Word>,
    },
    Subshell(Box<List>),
    Group(Box<List>),
    If {
        cond: Box<List>,
        then_branch: Box<List>,
        elifs: Vec<(List, List)>,
        else_branch: Option<Box<List>>,
    },
    For {
        var: String,
        /// `None` iterates over the positional parameters (`$@`).
        words: Option<Vec<Word>>,
        body: Box<List>,
    },
    While {
        cond: Box<List>,
        body: Box<List>,
        /// `true` for `until` (loop while the condition fails).
        until: bool,
    },
    Case {
        word: Word,
        arms: Vec<(Vec<Word>, List)>,
    },
    /// `select NAME [in words...]; do list; done` — a menu loop.
    Select {
        var: String,
        /// `None` iterates over the positional parameters (`$@`).
        words: Option<Vec<Word>>,
        body: Box<List>,
    },
    /// `name() compound` or `function name compound`.
    Function {
        name: String,
        body: Box<Command>,
    },
    Test2(Box<Test2Expr>),
}

#[derive(Debug, Clone)]
pub struct Command {
    pub kind: CommandKind,
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone)]
pub struct Pipeline {
    pub negate: bool,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LogicOp {
    And,
    Or,
}

#[derive(Debug, Clone)]
pub struct AndOr {
    pub first: Pipeline,
    pub rest: Vec<(LogicOp, Pipeline)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Terminator {
    Sequential,
    Background,
}

#[derive(Debug, Clone)]
pub struct List {
    pub items: Vec<(AndOr, Terminator)>,
}

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Stack of reserved words that end the list currently being
    /// parsed (`then`, `do`, `done`, `elif`, `else`, `fi`, …). Each
    /// `parse_list` pushes its own set and pops it on exit, so a
    /// nested construct sees only its own terminators.
    stops: Vec<Vec<&'static str>>,
    /// Heredoc bodies collected by the lexer, in operator order.
    /// `heredoc_seq` counts how many the parser has consumed; the
    /// two stay aligned because both run in token order.
    heredocs: Vec<HeredocBody>,
    heredoc_seq: usize,
    /// Alias table for command-position expansion (a clone of the
    /// shell's table at parse time — this is what makes aliases
    /// defined by an earlier command expand in a later one).
    aliases: HashMap<String, String>,
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Split a word of the form `NAME=value` into `(NAME, value-word)` when
/// it appears at the start of a simple command (before any argv word).
/// Returns `None` when the word is not an assignment.
pub fn split_assignment(word: &Word) -> Option<(String, Word)> {
    let WordPart::Literal(first) = word.parts.first()? else {
        return None;
    };
    let eq = first.find('=')?;
    let name = &first[..eq];
    if !valid_name(name) {
        return None;
    }
    let mut parts = word.parts.clone();
    parts[0] = WordPart::Literal(first[eq + 1..].to_string());
    Some((name.to_string(), Word { parts }))
}

impl Parser {
    pub fn new(
        tokens: Vec<Token>,
        heredocs: Vec<HeredocBody>,
        aliases: HashMap<String, String>,
    ) -> Parser {
        Parser {
            tokens,
            pos: 0,
            stops: Vec::new(),
            heredocs,
            heredoc_seq: 0,
            aliases,
        }
    }

    /// Replace the alias table (the incremental runner refreshes it
    /// after each item, so an alias defined by one command is visible
    /// when the next is parsed).
    pub fn set_aliases(&mut self, aliases: HashMap<String, String>) {
        self.aliases = aliases;
    }

    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn peek_at(&self, n: usize) -> &Token {
        self.tokens.get(self.pos + n).unwrap_or(&Token::Eof)
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn skip_newlines(&mut self) {
        while *self.peek() == Token::Newline {
            self.pos += 1;
        }
    }

    /// Is the next token a word with this exact literal text
    /// (unquoted — a quoted `'then'` is a command name, not a keyword)?
    fn peek_word_is(&self, text: &str) -> bool {
        match self.peek() {
            Token::Word(w) => w.as_literal() == Some(text),
            _ => false,
        }
    }

    /// Consume the next token, requiring a word with this literal text.
    fn expect_word(&mut self, text: &str) -> Result<(), String> {
        if self.peek_word_is(text) {
            self.bump();
            Ok(())
        } else {
            Err(format!("expected `{text}`, got {:?}", self.peek()))
        }
    }

    /// Consume the next token, requiring a plain word; return it.
    fn expect_word_token(&mut self, what: &str) -> Result<Word, String> {
        match self.bump() {
            Token::Word(w) => Ok(w),
            other => Err(format!("expected {what}, got {other:?}")),
        }
    }

    fn at_list_end(&self, stop_rparen: bool, stop_rbrace: bool) -> bool {
        match self.peek() {
            Token::Eof => true,
            Token::RParen if stop_rparen => true,
            Token::RBrace if stop_rbrace => true,
            Token::Word(w) => {
                let stops = self.stops.last();
                match (w.as_literal(), stops) {
                    (Some(lit), Some(stops)) => stops.contains(&lit),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub fn parse_list(
        &mut self,
        stop_rparen: bool,
        stop_rbrace: bool,
        stop_words: &[&'static str],
    ) -> Result<List, String> {
        self.stops.push(stop_words.to_vec());
        let result = self.parse_list_inner(stop_rparen, stop_rbrace);
        self.stops.pop();
        result
    }

    fn parse_list_inner(&mut self, stop_rparen: bool, stop_rbrace: bool) -> Result<List, String> {
        let mut items = Vec::new();
        self.skip_newlines();
        loop {
            if self.at_list_end(stop_rparen, stop_rbrace) {
                break;
            }
            let ao = self.parse_and_or(stop_rparen, stop_rbrace)?;
            let term = match self.peek() {
                Token::Semi => {
                    self.bump();
                    Terminator::Sequential
                }
                Token::Amp => {
                    self.bump();
                    Terminator::Background
                }
                _ => Terminator::Sequential,
            };
            items.push((ao, term));
            self.skip_newlines();
            if self.at_list_end(stop_rparen, stop_rbrace) {
                break;
            }
        }
        Ok(List { items })
    }

    /// Parse the next complete list (items separated by `;`/`&`,
    /// ended by a newline or end of input), or `None` at end of
    /// input. This is the incremental entry point `run_text` uses:
    /// bash parses one complete list before executing any of it, so
    /// an alias defined in a list is not expanded by later items in
    /// that same list (`alias ll=...; ll` fails in bash), but is
    /// expanded by the next list (`alias ll=...` newline `ll`). A
    /// newline after a `;` ends the list too (`alias ll=...;`
    /// newline `ll` expands). A compound command (`if`/`for`/…) is
    /// one item and is parsed whole, as in bash.
    pub fn next_list(&mut self) -> Result<Option<Vec<(AndOr, Terminator)>>, String> {
        self.skip_newlines();
        if matches!(self.peek(), Token::Eof) {
            return Ok(None);
        }
        let mut items = Vec::new();
        loop {
            let ao = self.parse_and_or(false, false)?;
            // Was this item followed by a `;`/`&` separator, or by
            // a newline / end of input (which ends the list)?
            let (term, sep) = match self.peek() {
                Token::Semi => {
                    self.bump();
                    (Terminator::Sequential, true)
                }
                Token::Amp => {
                    self.bump();
                    (Terminator::Background, true)
                }
                _ => (Terminator::Sequential, false),
            };
            items.push((ao, term));
            if !sep {
                break;
            }
            // After `;`/`&`, a newline or end of input ends the
            // list; otherwise the next item is on the same line and
            // belongs to this list.
            if matches!(
                self.peek(),
                Token::Newline | Token::Eof | Token::RParen | Token::RBrace
            ) {
                break;
            }
        }
        Ok(Some(items))
    }

    /// Alias expansion at command position. The first word of a
    /// command is replaced by the alias value's tokens (re-lexed);
    /// the value's own first word is expanded in turn, and when the
    /// value ends with a blank the following word is expanded too
    /// (bash's trailing-space rule). An alias is never expanded twice
    /// in one command, so `alias a=b; alias b=a` terminates. An empty
    /// value becomes `:` (a no-op) so the command does not vanish.
    /// Heredoc bodies contributed by an alias value are spliced into
    /// the body table at the current sequence position, keeping the
    /// operator-order alignment with the main input.
    fn expand_aliases(&mut self) -> Result<(), String> {
        let mut expanded: HashSet<String> = HashSet::new();
        // The command starts here; the loop moves `pos` while
        // checking following words, so restore it at the end.
        let start = self.pos;
        loop {
            let Token::Word(w) = self.peek().clone() else {
                break;
            };
            let Some(name) = w.as_literal().map(|s| s.to_string()) else {
                break;
            };
            let Some(value) = self.aliases.get(&name).cloned() else {
                break;
            };
            if expanded.contains(&name) {
                break;
            }
            expanded.insert(name);
            let trailing_space = value.chars().last().is_some_and(|c| c == ' ' || c == '\t');
            let output = lex(&value).map_err(|e| e.to_string())?;
            let mut value_tokens = output.tokens;
            value_tokens.pop(); // trailing Eof
                                // Heredocs inside the alias value: splice their bodies
                                // into the table at the current sequence position.
            if !output.heredocs.is_empty() {
                let at = self.heredoc_seq.min(self.heredocs.len());
                let mut idx = at;
                for body in output.heredocs {
                    self.heredocs.insert(idx, body);
                    idx += 1;
                }
            }
            if value_tokens.is_empty() {
                value_tokens = vec![Token::Word(Word::literal(":"))];
            }
            let n = value_tokens.len();
            self.tokens.splice(self.pos..self.pos + 1, value_tokens);
            if trailing_space {
                // Also expand the word after the spliced value.
                self.pos += n;
            }
            // Otherwise loop again: the spliced value's first word
            // may itself be an alias.
        }
        self.pos = start;
        Ok(())
    }

    fn parse_and_or(&mut self, stop_rparen: bool, stop_rbrace: bool) -> Result<AndOr, String> {
        let first = self.parse_pipeline(stop_rparen, stop_rbrace)?;
        let mut rest = Vec::new();
        loop {
            let op = match self.peek() {
                Token::AmpAmp => LogicOp::And,
                Token::PipePipe => LogicOp::Or,
                _ => break,
            };
            self.bump();
            self.skip_newlines();
            let pipe = self.parse_pipeline(stop_rparen, stop_rbrace)?;
            rest.push((op, pipe));
        }
        Ok(AndOr { first, rest })
    }

    fn parse_pipeline(&mut self, stop_rparen: bool, stop_rbrace: bool) -> Result<Pipeline, String> {
        let mut negate = false;
        if *self.peek() == Token::Bang {
            self.bump();
            negate = true;
        }
        let mut commands = vec![self.parse_command(stop_rparen, stop_rbrace)?];
        while *self.peek() == Token::Pipe {
            self.bump();
            self.skip_newlines();
            commands.push(self.parse_command(stop_rparen, stop_rbrace)?);
        }
        Ok(Pipeline { negate, commands })
    }

    fn parse_redirect(&mut self, fd: Option<i32>) -> Result<Redirect, String> {
        // Heredocs carry their body (collected by the lexer); the
        // word after the operator is the delimiter, consumed here.
        match self.peek() {
            Token::LessLess | Token::LessLessDash => {
                self.bump();
                match self.bump() {
                    Token::Word(_) => {}
                    other => return Err(format!("expected a heredoc delimiter, got {other:?}")),
                }
                let Some(body) = self.heredocs.get(self.heredoc_seq).cloned() else {
                    return Err("heredoc body missing (lexer/parser mismatch)".to_string());
                };
                self.heredoc_seq += 1;
                return Ok(Redirect {
                    fd: fd.unwrap_or(0),
                    kind: RedirKind::Heredoc {
                        body: body.body,
                        quoted: body.quoted,
                    },
                    target: Word::literal(""),
                });
            }
            Token::LessLessLess => {
                self.bump();
                let target = match self.bump() {
                    Token::Word(w) => w,
                    other => return Err(format!("expected a word after `<<<`, got {other:?}")),
                };
                return Ok(Redirect {
                    fd: fd.unwrap_or(0),
                    kind: RedirKind::Herestring,
                    target,
                });
            }
            _ => {}
        }
        let (kind, default_fd) = match self.bump() {
            Token::Less => (RedirKind::Input, 0),
            Token::Greater => (RedirKind::Output, 1),
            Token::GreaterGreater => (RedirKind::Append, 1),
            Token::LessAmp => (RedirKind::DupIn, 0),
            Token::GreaterAmp => (RedirKind::DupOut, 1),
            other => return Err(format!("expected a redirect operator, got {other:?}")),
        };
        let target = match self.bump() {
            Token::Word(w) => w,
            other => {
                return Err(format!(
                    "expected a redirect target after `{kind:?}`, got {other:?}"
                ))
            }
        };
        Ok(Redirect {
            fd: fd.unwrap_or(default_fd),
            kind,
            target,
        })
    }

    fn parse_command(&mut self, _stop_rparen: bool, _stop_rbrace: bool) -> Result<Command, String> {
        // Alias expansion happens at parse time, before keyword
        // recognition, as in bash.
        self.expand_aliases()?;
        // Reserved words are recognised only at command position.
        if let Token::Word(w) = self.peek() {
            if let Some(lit) = w.as_literal() {
                match lit {
                    "if" => return self.parse_if(),
                    "for" => return self.parse_for(),
                    "while" => return self.parse_while(false),
                    "until" => return self.parse_while(true),
                    "case" => return self.parse_case(),
                    "select" => return self.parse_select(),
                    "function" => return self.parse_function(),
                    "[[" => return self.parse_test2_command(),
                    _ => {}
                }
                // `name() compound` — a function definition.
                if valid_name(lit)
                    && *self.peek_at(1) == Token::LParen
                    && *self.peek_at(2) == Token::RParen
                {
                    let name = lit.to_string();
                    self.bump();
                    self.bump();
                    self.bump();
                    let body = self.parse_compound_body(&format!("function {name}"))?;
                    let mut redirects = Vec::new();
                    self.parse_redirects(&mut redirects)?;
                    return Ok(Command {
                        kind: CommandKind::Function {
                            name,
                            body: Box::new(body),
                        },
                        redirects,
                    });
                }
            }
        }
        match self.peek() {
            Token::LParen => {
                self.bump();
                let inner = self.parse_list(true, false, &[])?;
                match self.bump() {
                    Token::RParen => {}
                    other => return Err(format!("expected `)`, got {other:?}")),
                }
                let mut redirects = Vec::new();
                self.parse_redirects(&mut redirects)?;
                Ok(Command {
                    kind: CommandKind::Subshell(Box::new(inner)),
                    redirects,
                })
            }
            Token::LBrace => {
                self.bump();
                let inner = self.parse_list(false, true, &[])?;
                match self.bump() {
                    Token::RBrace => {}
                    other => return Err(format!("expected `}}`, got {other:?}")),
                }
                let mut redirects = Vec::new();
                self.parse_redirects(&mut redirects)?;
                Ok(Command {
                    kind: CommandKind::Group(Box::new(inner)),
                    redirects,
                })
            }
            Token::Word(_)
            | Token::Fd(_)
            | Token::Less
            | Token::Greater
            | Token::GreaterGreater
            | Token::LessAmp
            | Token::GreaterAmp
            | Token::LessLess
            | Token::LessLessDash
            | Token::LessLessLess => {
                let mut assignments = Vec::new();
                let mut argv = Vec::new();
                let mut redirects = Vec::new();
                loop {
                    match self.peek().clone() {
                        Token::Word(w) => {
                            self.bump();
                            if argv.is_empty() {
                                if let Some((name, value)) = split_assignment(&w) {
                                    assignments.push((name, value));
                                    continue;
                                }
                            }
                            argv.push(w);
                        }
                        Token::Fd(n) => {
                            self.bump();
                            match self.peek() {
                                Token::Less
                                | Token::Greater
                                | Token::GreaterGreater
                                | Token::LessAmp
                                | Token::GreaterAmp
                                | Token::LessLess
                                | Token::LessLessDash
                                | Token::LessLessLess => {
                                    redirects.push(self.parse_redirect(Some(n))?);
                                }
                                other => {
                                    return Err(format!(
                                        "expected a redirect after io-number {n}, got {other:?}"
                                    ))
                                }
                            }
                        }
                        Token::Bang if !argv.is_empty() => {
                            // `!` negates a pipeline only at the start
                            // of one (handled in parse_pipeline). Anywhere
                            // else it is an ordinary word — e.g. the
                            // `test` builtin's own NOT operator in
                            // `test ! -f file`. Without this arm the loop
                            // broke here and `-f` was executed as a
                            // command (negated 127, so the check passed
                            // vacuously). Found by the Phase 7 M6 QEMU
                            // boot test.
                            self.bump();
                            argv.push(Word::literal("!"));
                        }
                        Token::Less
                        | Token::Greater
                        | Token::GreaterGreater
                        | Token::LessAmp
                        | Token::GreaterAmp
                        | Token::LessLess
                        | Token::LessLessDash
                        | Token::LessLessLess => {
                            redirects.push(self.parse_redirect(None)?);
                        }
                        _ => break,
                    }
                }
                Ok(Command {
                    kind: CommandKind::Simple { assignments, argv },
                    redirects,
                })
            }
            other => Err(format!("expected a command, got {other:?}")),
        }
    }

    /// A function body must be a compound command (`{ }`, `( )`,
    /// `if`, `for`, `while`/`until`, `case`, `[[ ]]`). A simple
    /// command after `name()` is a syntax error, as in bash.
    fn parse_compound_body(&mut self, what: &str) -> Result<Command, String> {
        let is_compound = match self.peek() {
            Token::LParen | Token::LBrace => true,
            Token::Word(w) => matches!(
                w.as_literal(),
                Some("if" | "for" | "while" | "until" | "case" | "[[")
            ),
            _ => false,
        };
        if !is_compound {
            return Err(format!(
                "{what}: a function body must be a compound command, got {:?}",
                self.peek()
            ));
        }
        self.parse_command(false, false)
    }

    fn parse_if(&mut self) -> Result<Command, String> {
        self.bump(); // `if`
        let cond = self.parse_list(false, false, &["then"])?;
        self.expect_word("then")?;
        let then_branch = self.parse_list(false, false, &["elif", "else", "fi"])?;
        let mut elifs = Vec::new();
        while self.peek_word_is("elif") {
            self.bump();
            let elif_cond = self.parse_list(false, false, &["then"])?;
            self.expect_word("then")?;
            let elif_branch = self.parse_list(false, false, &["elif", "else", "fi"])?;
            elifs.push((elif_cond, elif_branch));
        }
        let mut else_branch = None;
        if self.peek_word_is("else") {
            self.bump();
            else_branch = Some(Box::new(self.parse_list(false, false, &["fi"])?));
        }
        self.expect_word("fi")?;
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::If {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                elifs,
                else_branch,
            },
            redirects,
        })
    }

    fn parse_for(&mut self) -> Result<Command, String> {
        self.bump(); // `for`
        let var_word = self.expect_word_token("a variable name after `for`")?;
        let var = match var_word.as_literal() {
            Some(v) if valid_name(v) => v.to_string(),
            _ => return Err(format!("for: expected a variable name, got {var_word:?}")),
        };
        let mut words = None;
        if self.peek_word_is("in") {
            self.bump();
            let mut list = Vec::new();
            loop {
                match self.peek() {
                    Token::Word(w) if w.as_literal() == Some("do") => break,
                    Token::Word(w) => {
                        list.push(w.clone());
                        self.bump();
                    }
                    _ => break,
                }
            }
            words = Some(list);
        }
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        match self.peek() {
            Token::Semi => {
                self.bump();
            }
            Token::Newline => {}
            Token::Word(w) if w.as_literal() == Some("do") => {
                return Err("for: expected `;` or a newline before `do`".to_string());
            }
            other => {
                return Err(format!(
                    "for: expected `;` or a newline before `do`, got {other:?}"
                ));
            }
        }
        self.skip_newlines();
        self.expect_word("do")?;
        let body = self.parse_list(false, false, &["done"])?;
        self.expect_word("done")?;
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::For {
                var,
                words,
                body: Box::new(body),
            },
            redirects,
        })
    }

    fn parse_while(&mut self, until: bool) -> Result<Command, String> {
        self.bump(); // `while` / `until`
        let cond = self.parse_list(false, false, &["do"])?;
        self.expect_word("do")?;
        let body = self.parse_list(false, false, &["done"])?;
        self.expect_word("done")?;
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::While {
                cond: Box::new(cond),
                body: Box::new(body),
                until,
            },
            redirects,
        })
    }

    fn parse_case(&mut self) -> Result<Command, String> {
        self.bump(); // `case`
        let word = self.expect_word_token("a word after `case`")?;
        self.expect_word("in")?;
        self.skip_newlines();
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            if self.peek_word_is("esac") {
                self.bump();
                break;
            }
            if *self.peek() == Token::Eof {
                return Err("case: expected `esac`".to_string());
            }
            // An optional `(` before the first pattern.
            if *self.peek() == Token::LParen {
                self.bump();
            }
            let mut patterns = Vec::new();
            loop {
                match self.peek().clone() {
                    Token::Word(w) => {
                        patterns.push(w);
                        self.bump();
                    }
                    other => return Err(format!("case: expected a pattern, got {other:?}")),
                }
                match self.peek() {
                    Token::Pipe => {
                        self.bump();
                    }
                    Token::RParen => {
                        self.bump();
                        break;
                    }
                    other => {
                        return Err(format!(
                            "case: expected `|` or `)` after a pattern, got {other:?}"
                        ))
                    }
                }
            }
            let body = self.parse_case_body()?;
            arms.push((patterns, body));
        }
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::Case { word, arms },
            redirects,
        })
    }

    /// The list after a case pattern, up to `;;` or `esac`.
    fn parse_case_body(&mut self) -> Result<List, String> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            // `;;` ends the arm.
            if *self.peek() == Token::Semi && *self.peek_at(1) == Token::Semi {
                self.bump();
                self.bump();
                break;
            }
            if self.peek_word_is("esac") || *self.peek() == Token::Eof {
                break;
            }
            let ao = self.parse_and_or(false, false)?;
            // `;;` ends the arm — checked here, before a single `;`
            // is consumed as a terminator.
            if *self.peek() == Token::Semi && *self.peek_at(1) == Token::Semi {
                self.bump();
                self.bump();
                items.push((ao, Terminator::Sequential));
                break;
            }
            let term = match self.peek() {
                Token::Semi => {
                    self.bump();
                    Terminator::Sequential
                }
                Token::Amp => {
                    self.bump();
                    Terminator::Background
                }
                _ => Terminator::Sequential,
            };
            items.push((ao, term));
        }
        Ok(List { items })
    }

    fn parse_function(&mut self) -> Result<Command, String> {
        self.bump(); // `function`
        let name_word = self.expect_word_token("a function name after `function`")?;
        let name = match name_word.as_literal() {
            Some(n) if valid_name(n) => n.to_string(),
            _ => {
                return Err(format!(
                    "function: expected a valid function name, got {name_word:?}"
                ))
            }
        };
        // Optional `()` after the name.
        if *self.peek() == Token::LParen && *self.peek_at(1) == Token::RParen {
            self.bump();
            self.bump();
        }
        let body = self.parse_compound_body(&format!("function {name}"))?;
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::Function {
                name,
                body: Box::new(body),
            },
            redirects,
        })
    }

    fn parse_test2_command(&mut self) -> Result<Command, String> {
        self.bump(); // `[[`
        let expr = self.parse_test2_or()?;
        match self.bump() {
            Token::Word(w) if w.as_literal() == Some("]]") => {}
            other => return Err(format!("expected `]]`, got {other:?}")),
        }
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::Test2(Box::new(expr)),
            redirects,
        })
    }

    fn parse_test2_or(&mut self) -> Result<Test2Expr, String> {
        let mut lhs = self.parse_test2_and()?;
        while *self.peek() == Token::PipePipe {
            self.bump();
            let rhs = self.parse_test2_and()?;
            lhs = Test2Expr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_test2_and(&mut self) -> Result<Test2Expr, String> {
        let mut lhs = self.parse_test2_not()?;
        while *self.peek() == Token::AmpAmp {
            self.bump();
            let rhs = self.parse_test2_not()?;
            lhs = Test2Expr::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_test2_not(&mut self) -> Result<Test2Expr, String> {
        if *self.peek() == Token::Bang {
            self.bump();
            Ok(Test2Expr::Not(Box::new(self.parse_test2_not()?)))
        } else {
            self.parse_test2_primary()
        }
    }

    fn parse_test2_primary(&mut self) -> Result<Test2Expr, String> {
        match self.peek().clone() {
            Token::LParen => {
                self.bump();
                let expr = self.parse_test2_or()?;
                match self.bump() {
                    Token::RParen => Ok(expr),
                    other => Err(format!("expected `)` in [[ ... ]], got {other:?}")),
                }
            }
            Token::Word(w) => {
                let lit = w.as_literal().map(|s| s.to_string());
                if let Some(op) = lit.clone() {
                    if crate::test2::is_test2_unary_op(&op) {
                        self.bump();
                        let operand = self.expect_word_token("an operand for a [[ ]] test")?;
                        return Ok(Test2Expr::Unary(op, operand));
                    }
                }
                let lhs = w;
                self.bump();
                match self.peek().clone() {
                    Token::Word(w2) => {
                        if let Some(op) = w2.as_literal() {
                            if crate::test2::is_test2_binary_op(op) {
                                self.bump();
                                let rhs = self.expect_word_token("an operand for a [[ ]] test")?;
                                return Ok(Test2Expr::Binary(lhs, op.to_string(), rhs));
                            }
                        }
                        Ok(Test2Expr::Str(lhs))
                    }
                    Token::Less => {
                        self.bump();
                        let rhs = self.expect_word_token("an operand for a [[ ]] test")?;
                        Ok(Test2Expr::Binary(lhs, "<".to_string(), rhs))
                    }
                    Token::Greater => {
                        self.bump();
                        let rhs = self.expect_word_token("an operand for a [[ ]] test")?;
                        Ok(Test2Expr::Binary(lhs, ">".to_string(), rhs))
                    }
                    _ => Ok(Test2Expr::Str(lhs)),
                }
            }
            other => Err(format!(
                "expected an expression in [[ ... ]], got {other:?}"
            )),
        }
    }

    fn parse_redirects(&mut self, out: &mut Vec<Redirect>) -> Result<(), String> {
        loop {
            match self.peek().clone() {
                Token::Fd(n) => {
                    self.bump();
                    match self.peek() {
                        Token::Less
                        | Token::Greater
                        | Token::GreaterGreater
                        | Token::LessAmp
                        | Token::GreaterAmp
                        | Token::LessLess
                        | Token::LessLessDash
                        | Token::LessLessLess => {
                            out.push(self.parse_redirect(Some(n))?);
                        }
                        other => {
                            return Err(format!(
                                "expected a redirect after io-number {n}, got {other:?}"
                            ))
                        }
                    }
                }
                Token::Less
                | Token::Greater
                | Token::GreaterGreater
                | Token::LessAmp
                | Token::GreaterAmp
                | Token::LessLess
                | Token::LessLessDash
                | Token::LessLessLess => {
                    out.push(self.parse_redirect(None)?);
                }
                _ => break,
            }
        }
        Ok(())
    }

    /// `select NAME [in words...] (';' | '\n') do list done` — the
    /// grammar mirrors `for` (see `parse_for`).
    fn parse_select(&mut self) -> Result<Command, String> {
        self.bump(); // `select`
        let var_word = self.expect_word_token("a variable name after `select`")?;
        let var = match var_word.as_literal() {
            Some(v) if valid_name(v) => v.to_string(),
            _ => {
                return Err(format!(
                    "select: expected a variable name, got {var_word:?}"
                ))
            }
        };
        let mut words = None;
        if self.peek_word_is("in") {
            self.bump();
            let mut list = Vec::new();
            loop {
                match self.peek() {
                    Token::Word(w) if w.as_literal() == Some("do") => break,
                    Token::Word(w) => {
                        list.push(w.clone());
                        self.bump();
                    }
                    _ => break,
                }
            }
            words = Some(list);
        }
        let mut redirects = Vec::new();
        self.parse_redirects(&mut redirects)?;
        match self.peek() {
            Token::Semi => {
                self.bump();
            }
            Token::Newline => {}
            Token::Word(w) if w.as_literal() == Some("do") => {
                return Err("select: expected `;` or a newline before `do`".to_string());
            }
            other => {
                return Err(format!(
                    "select: expected `;` or a newline before `do`, got {other:?}"
                ));
            }
        }
        self.skip_newlines();
        self.expect_word("do")?;
        let body = self.parse_list(false, false, &["done"])?;
        self.expect_word("done")?;
        self.parse_redirects(&mut redirects)?;
        Ok(Command {
            kind: CommandKind::Select {
                var,
                words,
                body: Box::new(body),
            },
            redirects,
        })
    }
}

/// Parse a whole input string into a `List`.
pub fn parse(input: &str) -> Result<List, String> {
    parse_with_aliases(input, &HashMap::new())
}

/// Parse a whole input string into a `List`, expanding aliases from
/// `aliases` at command position. A heredoc left unterminated at EOF
/// prints bash's warning and runs with the partial body collected.
pub fn parse_with_aliases(input: &str, aliases: &HashMap<String, String>) -> Result<List, String> {
    let output = crate::lexer::lex(input).map_err(|e| e.to_string())?;
    for inc in &output.incomplete {
        if !inc.delimiter.is_empty() {
            eprintln!(
                "dracsh: warning: here-document at line {} delimited by end-of-file (wanted `{}')",
                inc.line, inc.delimiter
            );
        }
    }
    let mut p = Parser::new(output.tokens, output.heredocs, aliases.clone());
    let list = p.parse_list(false, false, &[])?;
    match p.peek() {
        Token::Eof => Ok(list),
        other => Err(format!("unexpected token {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_and_logic() {
        let list = parse("echo a | cat && echo ok || echo no; sleep 1 &").unwrap();
        assert_eq!(list.items.len(), 2);
        let (ao, term) = &list.items[0];
        assert_eq!(term, &Terminator::Sequential);
        assert_eq!(ao.first.commands.len(), 2);
        assert_eq!(ao.rest.len(), 2);
        assert_eq!(ao.rest[0].0, LogicOp::And);
        assert_eq!(ao.rest[1].0, LogicOp::Or);
        assert_eq!(list.items[1].1, Terminator::Background);
    }

    #[test]
    fn assignments_and_redirects() {
        let list = parse("FOO=bar X=1 cmd arg 2>err >out").unwrap();
        let (ao, _) = &list.items[0];
        let cmd = &ao.first.commands[0];
        if let CommandKind::Simple {
            assignments, argv, ..
        } = &cmd.kind
        {
            assert_eq!(assignments.len(), 2);
            assert_eq!(assignments[0].0, "FOO");
            assert_eq!(argv.len(), 2);
        } else {
            panic!("expected simple command");
        }
        assert_eq!(cmd.redirects.len(), 2);
        assert_eq!(cmd.redirects[0].fd, 2);
        assert_eq!(cmd.redirects[0].kind, RedirKind::Output);
    }

    #[test]
    fn subshell_and_group() {
        let list = parse("(echo a; echo b) > f").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Subshell(_)
        ));
        let list = parse("{ echo a; }").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Group(_)
        ));
    }

    #[test]
    fn syntax_errors() {
        assert!(parse("echo |").is_err());
        assert!(parse("(echo a").is_err());
        assert!(parse("echo >").is_err());
    }

    #[test]
    fn negation() {
        let list = parse("! false").unwrap();
        assert!(list.items[0].0.first.negate);
    }

    #[test]
    fn if_elif_else() {
        let list = parse("if a; then b; elif c; then d; else e; fi").unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::If {
            cond,
            then_branch,
            elifs,
            else_branch,
        } = &cmd.kind
        {
            assert_eq!(cond.items.len(), 1);
            assert_eq!(then_branch.items.len(), 1);
            assert_eq!(elifs.len(), 1);
            assert_eq!(elifs[0].0.items.len(), 1);
            assert_eq!(elifs[0].1.items.len(), 1);
            assert!(else_branch.is_some());
        } else {
            panic!("expected if");
        }
        // Nested ifs and `fi` as a plain word elsewhere.
        let list = parse("if a; then if b; then c; fi; fi").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::If { .. }
        ));
    }

    #[test]
    fn for_while_until() {
        let list = parse("for i in a b c; do echo $i; done").unwrap();
        if let CommandKind::For { var, words, body } = &list.items[0].0.first.commands[0].kind {
            assert_eq!(var, "i");
            assert_eq!(words.as_ref().unwrap().len(), 3);
            assert_eq!(body.items.len(), 1);
        } else {
            panic!("expected for");
        }
        let list = parse("for i; do echo $i; done").unwrap();
        if let CommandKind::For { words, .. } = &list.items[0].0.first.commands[0].kind {
            assert!(words.is_none()); // iterates over $@
        } else {
            panic!("expected for");
        }
        let list = parse("while a; do b; done; until c; do d; done").unwrap();
        assert_eq!(list.items.len(), 2);
        if let CommandKind::While { until, .. } = &list.items[0].0.first.commands[0].kind {
            assert!(!until);
        } else {
            panic!("expected while");
        }
        if let CommandKind::While { until, .. } = &list.items[1].0.first.commands[0].kind {
            assert!(until);
        } else {
            panic!("expected until");
        }
    }

    #[test]
    fn case_arms() {
        let list = parse("case $x in (a|b) echo one;; *) echo other;; esac").unwrap();
        if let CommandKind::Case { word, arms } = &list.items[0].0.first.commands[0].kind {
            // `$x` is a Var part, not a literal word.
            assert!(word.as_literal().is_none());
            assert_eq!(arms.len(), 2);
            assert_eq!(arms[0].0.len(), 2);
            assert_eq!(arms[0].1.items.len(), 1);
            assert_eq!(arms[1].0.len(), 1);
        } else {
            panic!("expected case");
        }
        // No `;;` before `esac` is fine.
        let list = parse("case $x in a) echo one\nesac").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Case { .. }
        ));
    }

    #[test]
    fn function_defs() {
        let list = parse("greet() { echo hi; }").unwrap();
        if let CommandKind::Function { name, body } = &list.items[0].0.first.commands[0].kind {
            assert_eq!(name, "greet");
            assert!(matches!(body.kind, CommandKind::Group(_)));
        } else {
            panic!("expected function");
        }
        let list = parse("function f { echo hi; }").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Function { .. }
        ));
        let list = parse("function g() (echo hi)").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Function { .. }
        ));
        // A simple command is not a valid function body.
        assert!(parse("f() echo hi").is_err());
        // `name()` at command position is a definition, not a call.
        assert!(parse("f() { :; }; f").is_ok());
    }

    #[test]
    fn test2_parsing() {
        let list = parse("[[ -f /tmp && $x == *.txt || ! -z $y ]]").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Test2(_)
        ));
        assert!(parse("[[ -f /tmp ]").is_err()); // missing ]]
        assert!(parse("[[ $x == (a) ]]").is_err()); // unquoted ( is grouping
        let list = parse("[[ ($a -eq 1) ]]").unwrap();
        assert!(matches!(
            list.items[0].0.first.commands[0].kind,
            CommandKind::Test2(_)
        ));
    }

    #[test]
    fn control_flow_syntax_errors() {
        assert!(parse("if a; echo b; fi").is_err()); // missing then
        assert!(parse("if a; then b").is_err()); // missing fi
        assert!(parse("for i in a b do echo; done").is_err()); // missing ;
        assert!(parse("while a; echo b; done").is_err()); // missing do
        assert!(parse("case $x in a) echo;;").is_err()); // missing esac
        assert!(parse("for 1x in a; do :; done").is_err()); // bad var name
    }

    #[test]
    fn heredoc_redirect_parses() {
        let list = parse("cat <<EOF\nhello\nEOF").unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        assert_eq!(cmd.redirects.len(), 1);
        assert_eq!(cmd.redirects[0].fd, 0);
        if let RedirKind::Heredoc { body, quoted } = &cmd.redirects[0].kind {
            assert_eq!(body, "hello\n");
            assert!(!quoted);
        } else {
            panic!("expected heredoc redirect");
        }
        // Quoted delimiter: no expansion.
        let list = parse("cat <<'EOF'\n$x\nEOF").unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let RedirKind::Heredoc { quoted, .. } = &cmd.redirects[0].kind {
            assert!(quoted);
        } else {
            panic!("expected heredoc redirect");
        }
        // io-number: `cat 3<<EOF` redirects fd 3.
        let list = parse("cat 3<<EOF\nthree\nEOF").unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        assert_eq!(cmd.redirects[0].fd, 3);
        // Missing delimiter word is a syntax error.
        assert!(parse("cat <<").is_err());
        assert!(parse("cat << ;").is_err());
    }

    #[test]
    fn herestring_redirect_parses() {
        let list = parse("cat <<< hello").unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        assert_eq!(cmd.redirects.len(), 1);
        assert!(matches!(cmd.redirects[0].kind, RedirKind::Herestring));
        assert_eq!(cmd.redirects[0].target.as_literal(), Some("hello"));
    }

    #[test]
    fn select_parses() {
        let list = parse("select x in a b c; do echo $x; done").unwrap();
        if let CommandKind::Select { var, words, body } = &list.items[0].0.first.commands[0].kind {
            assert_eq!(var, "x");
            assert_eq!(words.as_ref().unwrap().len(), 3);
            assert_eq!(body.items.len(), 1);
        } else {
            panic!("expected select");
        }
        let list = parse("select x; do echo $x; done").unwrap();
        if let CommandKind::Select { words, .. } = &list.items[0].0.first.commands[0].kind {
            assert!(words.is_none()); // iterates over $@
        } else {
            panic!("expected select");
        }
        assert!(parse("select 1x in a; do :; done").is_err());
    }

    #[test]
    fn alias_expansion_at_parse_time() {
        let mut aliases = HashMap::new();
        aliases.insert("ll".to_string(), "ls -l".to_string());
        let list = parse_with_aliases("ll /tmp", &aliases).unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::Simple { argv, .. } = &cmd.kind {
            assert_eq!(argv[0].as_literal(), Some("ls"));
            assert_eq!(argv[1].as_literal(), Some("-l"));
            assert_eq!(argv[2].as_literal(), Some("/tmp"));
        } else {
            panic!("expected simple command");
        }
        // Recursive expansion: ll -> ls, ls -> echo.
        aliases.insert("ls".to_string(), "echo listed".to_string());
        let list = parse_with_aliases("ll", &aliases).unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::Simple { argv, .. } = &cmd.kind {
            assert_eq!(argv[0].as_literal(), Some("echo"));
        } else {
            panic!("expected simple command");
        }
        // A cycle stops instead of looping: a -> b -> a leaves `a`.
        aliases.clear();
        aliases.insert("a".to_string(), "b".to_string());
        aliases.insert("b".to_string(), "a".to_string());
        let list = parse_with_aliases("a", &aliases).unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::Simple { argv, .. } = &cmd.kind {
            assert_eq!(argv[0].as_literal(), Some("a"));
        } else {
            panic!("expected simple command");
        }
        // Trailing space: the following word is expanded too.
        aliases.clear();
        aliases.insert("e".to_string(), "echo ".to_string());
        aliases.insert("hi".to_string(), "echo HI".to_string());
        let list = parse_with_aliases("e hi", &aliases).unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::Simple { argv, .. } = &cmd.kind {
            assert_eq!(argv[0].as_literal(), Some("echo"));
            assert_eq!(argv[1].as_literal(), Some("echo"));
            assert_eq!(argv[2].as_literal(), Some("HI"));
        } else {
            panic!("expected simple command");
        }
        // Only the command word expands: `echo ll` stays literal.
        aliases.clear();
        aliases.insert("ll".to_string(), "ls -l".to_string());
        let list = parse_with_aliases("echo ll", &aliases).unwrap();
        let cmd = &list.items[0].0.first.commands[0];
        if let CommandKind::Simple { argv, .. } = &cmd.kind {
            assert_eq!(argv[1].as_literal(), Some("ll"));
        } else {
            panic!("expected simple command");
        }
    }
}
