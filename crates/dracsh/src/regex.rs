//! A small backtracking regular-expression engine for `[[ $x =~ re ]]`.
//!
//! Extended-regular-expression subset: literals, `.`, `*`, `+`, `?`,
//! `{m}`, `{m,}`, `{m,n}`, `[...]`, `[^...]`, `^`, `$`, `(...)`, `|`,
//! `\d \w \s \D \W \S` and escapes of metacharacters. Matching is an
//! unanchored search, as in bash `=~`. No external crates. A step
//! budget keeps pathological patterns from hanging the shell.

#[derive(Debug, Clone)]
enum ClassItem {
    Ch(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class {
        neg: bool,
        items: Vec<ClassItem>,
    },
    Group(Vec<Node>),
    Alt(Vec<Vec<Node>>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>, // None = unbounded
    },
    Start,
    End,
}

pub struct Regex {
    root: Vec<Node>,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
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

    fn parse_alt(&mut self) -> Result<Vec<Node>, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(vec![Node::Alt(branches)])
        }
    }

    fn parse_seq(&mut self) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            let first = nodes.is_empty();
            let mut node = self.parse_atom(first)?;
            // Quantifiers apply to the atom just parsed.
            loop {
                match self.peek() {
                    Some('*') => {
                        self.bump();
                        node = Node::Repeat {
                            node: Box::new(node),
                            min: 0,
                            max: None,
                        };
                    }
                    Some('+') => {
                        self.bump();
                        node = Node::Repeat {
                            node: Box::new(node),
                            min: 1,
                            max: None,
                        };
                    }
                    Some('?') => {
                        self.bump();
                        node = Node::Repeat {
                            node: Box::new(node),
                            min: 0,
                            max: Some(1),
                        };
                    }
                    Some('{') => {
                        let save = self.pos;
                        self.bump();
                        match self.parse_braces() {
                            Ok(Some((min, max))) => {
                                node = Node::Repeat {
                                    node: Box::new(node),
                                    min,
                                    max,
                                };
                            }
                            Ok(None) => {
                                // Not a `{m,n}` form: `{` is literal.
                                self.pos = save;
                                break;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    _ => break,
                }
            }
            nodes.push(node);
        }
        Ok(nodes)
    }

    /// Parse `{m}`, `{m,}` or `{m,n}` after the `{` was consumed.
    /// Returns `Ok(None)` when this is not a brace-quantifier form
    /// at all (the `{` is then literal), and `Err` for a well-formed
    /// but invalid range (`max < min`).
    fn parse_braces(&mut self) -> Result<Option<(u32, Option<u32>)>, String> {
        let mut min = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                min.push(c);
                self.bump();
            } else {
                break;
            }
        }
        if min.is_empty() {
            return Ok(None);
        }
        let min: u32 = min.parse().map_err(|_| "bad {m,n}".to_string())?;
        match self.peek() {
            Some('}') => {
                self.bump();
                Ok(Some((min, Some(min))))
            }
            Some(',') => {
                self.bump();
                let mut max = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        max.push(c);
                        self.bump();
                    } else {
                        break;
                    }
                }
                match self.peek() {
                    Some('}') => {
                        self.bump();
                        if max.is_empty() {
                            Ok(Some((min, None)))
                        } else {
                            let max: u32 = max.parse().map_err(|_| "bad {m,n}".to_string())?;
                            if max < min {
                                return Err("bad {m,n}: max < min".to_string());
                            }
                            Ok(Some((min, Some(max))))
                        }
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    fn parse_atom(&mut self, first: bool) -> Result<Node, String> {
        match self.bump() {
            None => Err("unexpected end of pattern".to_string()),
            Some('(') => {
                let inner = self.parse_alt()?;
                match self.bump() {
                    Some(')') => Ok(Node::Group(inner)),
                    _ => Err("unterminated group".to_string()),
                }
            }
            Some('[') => self.parse_class(),
            Some('.') => Ok(Node::Any),
            Some('^') if first => Ok(Node::Start),
            Some('$') => {
                // `$` is an anchor only at the end of a branch; the
                // parser cannot see ahead here, so treat a `$` followed
                // by `)`, `|` or end-of-pattern as an anchor.
                match self.peek() {
                    None | Some('|') | Some(')') => Ok(Node::End),
                    _ => Ok(Node::Char('$')),
                }
            }
            Some('\\') => match self.bump() {
                Some('d') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Digit(false)],
                }),
                Some('D') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Digit(true)],
                }),
                Some('w') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Word(false)],
                }),
                Some('W') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Word(true)],
                }),
                Some('s') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Space(false)],
                }),
                Some('S') => Ok(Node::Class {
                    neg: false,
                    items: vec![ClassItem::Space(true)],
                }),
                Some('n') => Ok(Node::Char('\n')),
                Some('t') => Ok(Node::Char('\t')),
                Some('r') => Ok(Node::Char('\r')),
                Some(c) => Ok(Node::Char(c)),
                None => Err("trailing backslash".to_string()),
            },
            Some(c) => Ok(Node::Char(c)),
        }
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let mut neg = false;
        if self.peek() == Some('^') {
            neg = true;
            self.bump();
        }
        let mut items = Vec::new();
        // A `]` as the first class char is a literal member.
        let mut first = true;
        loop {
            let Some(c) = self.bump() else {
                return Err("unterminated character class".to_string());
            };
            if c == ']' && !first {
                break;
            }
            first = false;
            if c == '\\' {
                match self.bump() {
                    Some('d') => items.push(ClassItem::Digit(false)),
                    Some('D') => items.push(ClassItem::Digit(true)),
                    Some('w') => items.push(ClassItem::Word(false)),
                    Some('W') => items.push(ClassItem::Word(true)),
                    Some('s') => items.push(ClassItem::Space(false)),
                    Some('S') => items.push(ClassItem::Space(true)),
                    Some('n') => items.push(ClassItem::Ch('\n')),
                    Some('t') => items.push(ClassItem::Ch('\t')),
                    Some('r') => items.push(ClassItem::Ch('\r')),
                    Some(x) => items.push(ClassItem::Ch(x)),
                    None => return Err("unterminated character class".to_string()),
                }
                continue;
            }
            if self.peek() == Some('-') && !matches!(self.chars.get(self.pos + 1), Some(']') | None)
            {
                self.bump(); // consume `-`
                let hi = self
                    .bump()
                    .ok_or_else(|| "unterminated character class".to_string())?;
                let hi = if hi == '\\' {
                    self.bump()
                        .ok_or_else(|| "unterminated character class".to_string())?
                } else {
                    hi
                };
                items.push(ClassItem::Range(c, hi));
            } else {
                items.push(ClassItem::Ch(c));
            }
        }
        Ok(Node::Class { neg, items })
    }
}

impl Regex {
    /// Compile a pattern. Errors are plain strings for the caller.
    pub fn new(pattern: &str) -> Result<Regex, String> {
        let mut p = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
        };
        let root = p.parse_alt()?;
        if p.pos != p.chars.len() {
            return Err("unexpected `)` in pattern".to_string());
        }
        Ok(Regex { root })
    }

    /// Unanchored search: does the pattern match anywhere in `text`?
    pub fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let mut m = Matcher {
            text: &chars,
            budget: 200_000,
        };
        for start in 0..=chars.len() {
            if m.match_seq(&self.root, start).is_some() {
                return true;
            }
            if m.budget == 0 {
                return false;
            }
        }
        false
    }

    /// Leftmost non-overlapping matches as (start, end) char spans.
    /// Empty matches are skipped (as GNU `grep -o` does): the scan
    /// advances one char past an empty match instead of emitting it.
    pub fn find_iter(&self, text: &str) -> Vec<(usize, usize)> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut start = 0;
        while start <= chars.len() {
            let mut m = Matcher {
                text: &chars,
                budget: 200_000,
            };
            match m.match_seq(&self.root, start) {
                Some(end) if end > start => {
                    out.push((start, end));
                    start = end;
                }
                _ => start += 1,
            }
        }
        out
    }
}

struct Matcher<'a> {
    text: &'a [char],
    budget: u64,
}

impl Matcher<'_> {
    fn tick(&mut self) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        true
    }

    fn match_seq(&mut self, nodes: &[Node], pos: usize) -> Option<usize> {
        if !self.tick() {
            return None;
        }
        if nodes.is_empty() {
            return Some(pos);
        }
        let (first, rest) = nodes.split_first().unwrap();
        let ends = self.match_node(first, pos);
        for end in ends {
            if let Some(final_end) = self.match_seq(rest, end) {
                return Some(final_end);
            }
            if self.budget == 0 {
                return None;
            }
        }
        None
    }

    /// Possible end positions after matching one node at `pos`,
    /// greedy order (longest first for `*`/`+`).
    fn match_node(&mut self, node: &Node, pos: usize) -> Vec<usize> {
        if !self.tick() {
            return Vec::new();
        }
        match node {
            Node::Char(c) => {
                if pos < self.text.len() && self.text[pos] == *c {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Any => {
                if pos < self.text.len() && self.text[pos] != '\n' {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Class { neg, items } => {
                if pos < self.text.len() && class_matches(items, self.text[pos]) != *neg {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Group(inner) => {
                // All ends the group can produce.
                let mut ends = Vec::new();
                self.collect_ends(inner, pos, &mut ends);
                ends
            }
            Node::Alt(branches) => {
                let mut ends = Vec::new();
                for b in branches {
                    self.collect_ends(b, pos, &mut ends);
                }
                ends
            }
            Node::Repeat { node, min, max } => {
                // Walk repetitions, collecting ends reached at >= min
                // repetitions. Greedy order: longest first.
                let mut valid: Vec<usize> = Vec::new();
                if *min == 0 {
                    valid.push(pos);
                }
                let mut cur = vec![pos];
                let mut count = 0u32;
                loop {
                    if let Some(m) = max {
                        if count >= *m {
                            break;
                        }
                    }
                    let mut next = Vec::new();
                    for p in &cur {
                        for e in self.match_node(node, *p) {
                            // Guard against empty matches looping forever.
                            if e != *p && !next.contains(&e) {
                                next.push(e);
                            }
                        }
                    }
                    if next.is_empty() {
                        break;
                    }
                    count += 1;
                    if count >= *min {
                        for e in &next {
                            if !valid.contains(e) {
                                valid.push(*e);
                            }
                        }
                    }
                    cur = next;
                    if self.budget == 0 {
                        break;
                    }
                }
                valid.sort_by(|a, b| b.cmp(a));
                valid
            }
            Node::Start => {
                if pos == 0 {
                    vec![pos]
                } else {
                    Vec::new()
                }
            }
            Node::End => {
                if pos == self.text.len() {
                    vec![pos]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Collect every end position `nodes` can match from `pos`.
    fn collect_ends(&mut self, nodes: &[Node], pos: usize, out: &mut Vec<usize>) {
        if nodes.is_empty() {
            if !out.contains(&pos) {
                out.push(pos);
            }
            return;
        }
        let (first, rest) = nodes.split_first().unwrap();
        let ends = self.match_node(first, pos);
        for e in ends {
            self.collect_ends(rest, e, out);
            if self.budget == 0 {
                return;
            }
        }
    }
}

fn class_matches(items: &[ClassItem], c: char) -> bool {
    for item in items {
        match item {
            ClassItem::Ch(x) => {
                if *x == c {
                    return true;
                }
            }
            ClassItem::Range(lo, hi) => {
                if *lo <= c && c <= *hi {
                    return true;
                }
            }
            ClassItem::Digit(neg) => {
                if c.is_ascii_digit() != *neg {
                    return true;
                }
            }
            ClassItem::Word(neg) => {
                if (c.is_ascii_alphanumeric() || c == '_') != *neg {
                    return true;
                }
            }
            ClassItem::Space(neg) => {
                if c.is_whitespace() != *neg {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pat: &str, text: &str) -> bool {
        Regex::new(pat).unwrap().is_match(text)
    }

    #[test]
    fn literals_and_anchors() {
        assert!(m("hello", "say hello there"));
        assert!(!m("hello", "say bye"));
        assert!(m("^hello", "hello world"));
        assert!(!m("^hello", "say hello"));
        assert!(m("world$", "hello world"));
        assert!(!m("world$", "world peace"));
        assert!(m("^a.c$", "abc"));
        assert!(!m("^a.c$", "axyzc"));
        assert!(m("a.c", "xaacz"));
    }

    #[test]
    fn quantifiers_and_classes() {
        assert!(m("ab*c", "ac"));
        assert!(m("ab*c", "abbbbc"));
        assert!(m("ab+c", "ac") == false);
        assert!(m("ab+c", "abbc"));
        assert!(m("colou?r", "color"));
        assert!(m("colou?r", "colour"));
        assert!(m("[0-9]+", "abc123def"));
        assert!(!m("^[0-9]+$", "12a"));
        assert!(m("^[^0-9]+$", "abc"));
        assert!(m("a{2,3}", "aa"));
        assert!(m("a{2,3}", "aaa"));
        assert!(!m("a{2,3}", "a"));
        assert!(!m("^a{2,3}$", "aaaa"));
        assert!(m("^\\d{3}-\\d{4}$", "555-1234"));
        assert!(m("^\\w+$", "abc_123"));
        assert!(!m("^\\w+$", "abc-123"));
        assert!(m("a|b", "xbz"));
        assert!(m("^(foo|bar)$", "bar"));
        assert!(!m("^(foo|bar)$", "baz"));
        assert!(m("(ab)+", "ababab"));
        assert!(m("^\\s*$", "   "));
    }

    #[test]
    fn bad_patterns_error() {
        assert!(Regex::new("(abc").is_err());
        assert!(Regex::new("[abc").is_err());
        assert!(Regex::new("a{2,1}").is_err());
        assert!(Regex::new("a\\").is_err());
    }

    #[test]
    fn catastrophic_input_stays_fast() {
        // (a+)+$ on a long non-matching input is the classic blowup.
        let text = "a".repeat(30) + "b";
        let start = std::time::Instant::now();
        assert!(!m("(a+)+$", &text));
        assert!(start.elapsed().as_secs() < 5);
    }
}
