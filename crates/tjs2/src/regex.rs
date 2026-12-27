//! Minimal zero-dependency regular expression engine for TJS2 `/.../`
//! literals.
//!
//! Supports the subset used by KAG3 system scripts: anchors `^` / `$`, `.`,
//! character classes (`[...]`, `[^...]`, ranges), escapes (`\s \S \d \D \w \W`
//! and literal escapes), groups `(...)` / `(?:...)`, alternation `|`, and the
//! quantifiers `* + ?` (greedy and lazy). Matching runs on a small backtracking
//! instruction VM so nested groups/quantifiers work without recursion bombs.

#[derive(Clone, Debug)]
enum Node {
    Char(char),
    Any,
    Class {
        negate: bool,
        ranges: Vec<(char, char)>,
    },
    Start,
    End,
    Save(usize),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
}

#[derive(Clone, Debug)]
enum Inst {
    Char(char),
    Any,
    Class {
        negate: bool,
        ranges: Vec<(char, char)>,
    },
    Start,
    End,
    Save(usize),
    Jump(usize),
    Split(usize, usize),
    Match,
}

/// A match result: `groups[0]` is the whole match, `groups[i]` capture group
/// `i` (char indices into the input).
pub struct RegexMatch {
    pub groups: Vec<Option<(usize, usize)>>,
}

pub struct Regex {
    insts: Vec<Inst>,
    groups: usize,
    slot_count: usize,
    ignore_case: bool,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn parse_alt(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => items.push(self.parse_quantified()?),
            }
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(Node::Seq(items))
        }
    }

    fn parse_quantified(&mut self) -> Result<Node, String> {
        let atom = self.parse_atom()?;
        let (min, max) = match self.peek() {
            Some('*') => {
                self.bump();
                (0, None)
            }
            Some('+') => {
                self.bump();
                (1, None)
            }
            Some('?') => {
                self.bump();
                (0, Some(1))
            }
            _ => return Ok(atom),
        };
        let lazy = if self.peek() == Some('?') {
            self.bump();
            true
        } else {
            false
        };
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn parse_atom(&mut self) -> Result<Node, String> {
        let c = self
            .bump()
            .ok_or_else(|| "unexpected end of regular expression".to_string())?;
        match c {
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '.' => Ok(Node::Any),
            '(' => {
                let mut index = None;
                if self.peek() == Some('?') && self.peek_at(1) == Some(':') {
                    self.bump();
                    self.bump();
                } else {
                    self.groups += 1;
                    index = Some(self.groups);
                }
                let inner = self.parse_alt()?;
                if self.bump() != Some(')') {
                    return Err("unterminated group in regular expression".to_string());
                }
                Ok(match index {
                    Some(i) => Node::Seq(vec![Node::Save(i * 2), inner, Node::Save(i * 2 + 1)]),
                    None => inner,
                })
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' => Err(format!("nothing to repeat before '{}'", c)),
            other => Ok(Node::Char(other)),
        }
    }

    fn parse_escape(&mut self) -> Result<Node, String> {
        let c = self
            .bump()
            .ok_or_else(|| "trailing backslash in regular expression".to_string())?;
        Ok(match c {
            's' => whitespace_class(false),
            'S' => whitespace_class(true),
            'd' => digit_class(false),
            'D' => digit_class(true),
            'w' => word_class(false),
            'W' => word_class(true),
            'n' => Node::Char('\n'),
            'r' => Node::Char('\r'),
            't' => Node::Char('\t'),
            'f' => Node::Char('\u{0c}'),
            'v' => Node::Char('\u{0b}'),
            other => Node::Char(other),
        })
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let negate = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut ranges: Vec<(char, char)> = Vec::new();
        let mut first = true;
        loop {
            let c = self
                .bump()
                .ok_or_else(|| "unterminated character class".to_string())?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                let e = self
                    .bump()
                    .ok_or_else(|| "unterminated character class".to_string())?;
                match e {
                    'd' => {
                        ranges.push(('0', '9'));
                        continue;
                    }
                    'w' => {
                        add_word_ranges(&mut ranges);
                        continue;
                    }
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.peek_at(1).map(|ch| ch != ']').unwrap_or(false) {
                self.bump();
                let hi_raw = self
                    .bump()
                    .ok_or_else(|| "unterminated character class".to_string())?;
                let hi = if hi_raw == '\\' {
                    let e = self
                        .bump()
                        .ok_or_else(|| "unterminated character class".to_string())?;
                    match e {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        other => other,
                    }
                } else {
                    hi_raw
                };
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(Node::Class { negate, ranges })
    }
}

fn whitespace_class(negate: bool) -> Node {
    Node::Class {
        negate,
        ranges: vec![
            (' ', ' '),
            ('\t', '\t'),
            ('\n', '\n'),
            ('\r', '\r'),
            ('\u{0b}', '\u{0b}'),
            ('\u{0c}', '\u{0c}'),
        ],
    }
}

fn digit_class(negate: bool) -> Node {
    Node::Class {
        negate,
        ranges: vec![('0', '9')],
    }
}

fn add_word_ranges(ranges: &mut Vec<(char, char)>) {
    ranges.push(('a', 'z'));
    ranges.push(('A', 'Z'));
    ranges.push(('0', '9'));
    ranges.push(('_', '_'));
}

fn word_class(negate: bool) -> Node {
    let mut ranges = Vec::new();
    add_word_ranges(&mut ranges);
    Node::Class { negate, ranges }
}

fn compile_alt(branches: &[Node], out: &mut Vec<Inst>) {    if branches.is_empty() {
        return;
    }
    if branches.len() == 1 {
        compile_node(&branches[0], out);
        return;
    }
    let mut jumps = Vec::new();
    compile_alt_chain(branches, out, &mut jumps);
    let end = out.len();
    for j in jumps {
        if let Inst::Jump(t) = &mut out[j] {
            *t = end;
        }
    }
}

fn compile_alt_chain(branches: &[Node], out: &mut Vec<Inst>, jumps: &mut Vec<usize>) {
    if branches.len() == 1 {
        compile_node(&branches[0], out);
        return;
    }
    let split_pc = out.len();
    out.push(Inst::Split(0, 0));
    let first_start = out.len();
    compile_node(&branches[0], out);
    jumps.push(out.len());
    out.push(Inst::Jump(0));
    let second_start = out.len();
    out[split_pc] = Inst::Split(first_start, second_start);
    compile_alt_chain(&branches[1..], out, jumps);
}

fn compile_node(node: &Node, out: &mut Vec<Inst>) {
    match node {
        Node::Char(c) => out.push(Inst::Char(*c)),
        Node::Any => out.push(Inst::Any),
        Node::Class { negate, ranges } => out.push(Inst::Class {
            negate: *negate,
            ranges: ranges.clone(),
        }),
        Node::Start => out.push(Inst::Start),
        Node::End => out.push(Inst::End),
        Node::Save(slot) => out.push(Inst::Save(*slot)),
        Node::Seq(items) => {
            for it in items {
                compile_node(it, out);
            }
        }
        Node::Alt(branches) => compile_alt(branches, out),
        Node::Repeat {
            node,
            min,
            max,
            lazy,
        } => {
            for _ in 0..*min {
                compile_node(node, out);
            }
            match max {
                None => {
                    let split_pc = out.len();
                    out.push(Inst::Split(0, 0));
                    let body_start = out.len();
                    compile_node(node, out);
                    out.push(Inst::Jump(split_pc));
                    let after = out.len();
                    out[split_pc] = if *lazy {
                        Inst::Split(after, body_start)
                    } else {
                        Inst::Split(body_start, after)
                    };
                }
                Some(m) => {
                    for _ in *min..*m {
                        let split_pc = out.len();
                        out.push(Inst::Split(0, 0));
                        let body_start = out.len();
                        compile_node(node, out);
                        let after = out.len();
                        out[split_pc] = if *lazy {
                            Inst::Split(after, body_start)
                        } else {
                            Inst::Split(body_start, after)
                        };
                    }
                }
            }
        }
    }
}

impl Regex {
    pub fn compile(pattern: &str) -> Result<Regex, String> {
        Regex::compile_with_flags(pattern, "")
    }

    pub fn compile_with_flags(pattern: &str, flags: &str) -> Result<Regex, String> {
        let mut parser = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
        };
        let node = parser.parse_alt()?;
        if parser.pos != parser.chars.len() {
            return Err("unexpected ')' in regular expression".to_string());
        }
        let groups = parser.groups;
        let mut insts = Vec::new();
        insts.push(Inst::Save(0));
        compile_node(&node, &mut insts);
        insts.push(Inst::Save(1));
        insts.push(Inst::Match);
        Ok(Regex {
            insts,
            groups,
            slot_count: 2 * (groups + 1),
            ignore_case: flags.contains('i'),
        })
    }

    fn run_at(&self, input: &[char], start: usize) -> Option<RegexMatch> {
        let mut stack: Vec<(usize, usize, Vec<Option<usize>>)> =
            vec![(0, start, vec![None; self.slot_count])];
        let mut steps = 0usize;
        while let Some((mut pc, mut pos, mut saves)) = stack.pop() {
            loop {
                steps += 1;
                if steps > 2_000_000 {
                    return None;
                }
                match &self.insts[pc] {
                    Inst::Char(c) => {
                        if let Some(&ch) = input.get(pos) {
                            let hit = if self.ignore_case {
                                ch == *c || ch.to_lowercase().eq(c.to_lowercase())
                            } else {
                                ch == *c
                            };
                            if hit {
                                pos += 1;
                                pc += 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    Inst::Any => match input.get(pos) {
                        Some(&ch) if ch != '\n' => {
                            pos += 1;
                            pc += 1;
                        }
                        _ => break,
                    },
                    Inst::Class { negate, ranges } => match input.get(pos) {
                        Some(&ch)
                            if ranges.iter().any(|&(lo, hi)| {
                                if lo <= ch && ch <= hi {
                                    true
                                } else if self.ignore_case {
                                    ch.to_lowercase()
                                        .chain(ch.to_uppercase())
                                        .any(|v| lo <= v && v <= hi)
                                } else {
                                    false
                                }
                            }) != *negate =>
                        {
                            pos += 1;
                            pc += 1;
                        }
                        _ => break,
                    },
                    Inst::Start => {
                        if pos == 0 {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::End => {
                        if pos == input.len() {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Save(slot) => {
                        saves[*slot] = Some(pos);
                        pc += 1;
                    }
                    Inst::Jump(t) => pc = *t,
                    Inst::Split(a, b) => {
                        stack.push((*b, pos, saves.clone()));
                        pc = *a;
                    }
                    Inst::Match => {
                        let mut groups = Vec::with_capacity(self.groups + 1);
                        for g in 0..=self.groups {
                            let s = saves.get(g * 2).copied().flatten();
                            let e = saves.get(g * 2 + 1).copied().flatten();
                            groups.push(match (s, e) {
                                (Some(s), Some(e)) => Some((s, e)),
                                _ => None,
                            });
                        }
                        return Some(RegexMatch { groups });
                    }
                }
            }
        }
        None
    }

    pub(crate) fn find_from_chars(&self, input: &[char], start: usize) -> Option<RegexMatch> {
        for s in start..=input.len() {
            if let Some(m) = self.run_at(input, s) {
                return Some(m);
            }
        }
        None
    }

    pub fn replace(&self, input: &str, replacement: &str, global: bool) -> String {
        let chars: Vec<char> = input.chars().collect();
        let mut out = String::new();
        let mut last = 0usize;
        let mut search = 0usize;
        loop {
            let Some(m) = self.find_from_chars(&chars, search) else {
                break;
            };
            let Some((ms, me)) = m.groups.first().copied().flatten() else {
                break;
            };
            out.extend(&chars[last..ms]);
            // TJS2's RegExp replace treats the replacement as a literal string.
            out.push_str(replacement);
            last = me;
            if !global {
                break;
            }
            if me == ms {
                if me >= chars.len() {
                    break;
                }
                out.push(chars[me]);
                last = me + 1;
                search = me + 1;
            } else {
                search = me;
            }
        }
        out.extend(&chars[last..]);
        out
    }
}
