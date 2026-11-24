//! dracsh parser — token stream into the command AST.
//!
//! Grammar (M1 subset; control flow lands in M2):
//! ```text
//! list      := and_or ((';' | '&' | '\n') and_or)* [terminator]
//! and_or    := pipeline (('&&' | '||') pipeline)*
//! pipeline  := ['!'] command ('|' command)*
//! command   := simple | '(' list ')' | '{' list '}'   [redirects]
//! simple    := (NAME=word | word | redirect)+
//! redirect  := [n] ('<' | '>' | '>>' | '>&' | '<&') word
//! ```

use crate::lexer::{Token, Word, WordPart};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RedirKind {
    Input,
    Output,
    Append,
    /// `<&` — duplicate an fd for input.
    DupIn,
    /// `>&` — duplicate an fd for output.
    DupOut,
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
    pub fn new(tokens: Vec<Token>) -> Parser {
        Parser { tokens, pos: 0 }
    }

    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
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

    fn at_list_end(&self, stop_rparen: bool, stop_rbrace: bool) -> bool {
        match self.peek() {
            Token::Eof => true,
            Token::RParen if stop_rparen => true,
            Token::RBrace if stop_rbrace => true,
            _ => false,
        }
    }

    pub fn parse_list(&mut self, stop_rparen: bool, stop_rbrace: bool) -> Result<List, String> {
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
        match self.peek() {
            Token::LParen => {
                self.bump();
                let inner = self.parse_list(true, false)?;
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
                let inner = self.parse_list(false, true)?;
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
            | Token::GreaterAmp => {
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
                                | Token::GreaterAmp => {
                                    redirects.push(self.parse_redirect(Some(n))?);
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
                        | Token::GreaterAmp => {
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
                        | Token::GreaterAmp => {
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
                | Token::GreaterAmp => {
                    out.push(self.parse_redirect(None)?);
                }
                _ => break,
            }
        }
        Ok(())
    }
}

/// Parse a whole input string into a `List`.
pub fn parse(input: &str) -> Result<List, String> {
    let tokens = crate::lexer::lex(input).map_err(|e| e.to_string())?;
    let mut p = Parser::new(tokens);
    let list = p.parse_list(false, false)?;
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
}
