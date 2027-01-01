//! TJS2 lexer: tokens for the supported language subset.
//!
//! Identifiers accept Unicode letters (CJK identifiers appear in real KAG/TJS
//! scripts). Comments are `//` and `/* ... */`. Numeric literals support
//! decimal/hex integers and decimal/exponent reals. Strings are single or
//! double quoted with `\n \r \t \0 \\ \' \" \xNN \uNNNN` escapes.

use crate::CompileError;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Real(f64),
    Str(String),
    /// `<% xx xx ... %>` octet literal.
    OctetLit(Vec<u8>),
    /// `/pattern/flags` regular expression literal.
    Regex(String, String),
    Ident(String),

    // keywords
    Var,
    Const,
    Debugger,
    Function,
    Class,
    If,
    Else,
    While,
    Do,
    For,
    Return,
    Break,
    Continue,
    Try,
    Catch,
    Finally,
    Throw,
    New,
    This,
    Void,
    Null,
    True,
    False,
    Typeof,
    Extends,
    Super,
    Instanceof,
    Delete,
    Invalidate,
    IsValid,
    InContextOf,
    With,
    Switch,
    Case,
    Default,
    Property,
    Getter,
    Setter,
    IntKw,
    RealKw,
    StringKw,
    OctetKw,

    // punctuation / operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    /// `%[` — object literal opening.
    PercentLBracket,
    Semi,
    Comma,
    Dot,
    /// `...` — argument omission / forwarding.
    Ellipsis,
    Colon,
    Question,
    /// `<->` — swap operator.
    Swap,

    Assign,
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,

    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Backslash,
    Bang,
    Tilde,
    AndAnd,
    OrOr,
    AndAndEq,
    OrOrEq,
    Amp,
    Pipe,
    Caret,
    Shl,
    Shr,
    Ushr,
    PlusPlus,
    MinusMinus,
    /// `#` — character code of the first character of a string.
    Sharp,
    /// `$` — string from a character code.
    Dollar,

    PlusEq,
    MinusEq,    StarEq,
    SlashEq,
    PercentEq,
    BackslashEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    UshrEq,

    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, CompileError> {
    let chars: Vec<char> = src.chars().collect();
    // Strip a leading UTF-8 BOM (common in KAG3 script distributions).
    let start = if chars.first() == Some(&'\u{feff}') { 1 } else { 0 };
    let mut lx = Lexer {
        chars: &chars,
        pos: start,
        line: 1,
        out: Vec::new(),
    };
    lx.run()?;
    Ok(lx.out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StrSegmentEnd {
    Quote,
    InterpBrace,
    InterpAmp,
}

struct Lexer<'a> {
    chars: &'a [char],
    pos: usize,
    line: u32,
    out: Vec<Token>,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied();
        if let Some(ch) = c {
            self.pos += 1;
            if ch == '\n' {
                self.line += 1;
            }
        }
        c
    }

    fn err(&self, msg: impl Into<String>) -> CompileError {
        CompileError::new(self.line, msg)
    }

    fn push(&mut self, tok: Tok) {
        self.out.push(Token {
            tok,
            line: self.line,
        });
    }

    fn run(&mut self) -> Result<(), CompileError> {
        while self.lex_one_token()? {}
        self.push(Tok::Eof);
        Ok(())
    }

    /// Lex one token (skipping leading whitespace/comments). Returns `false`
    /// at end of input.
    fn lex_one_token(&mut self) -> Result<bool, CompileError> {
        self.skip_trivia()?;
        let ch = match self.peek() {
            Some(c) => c,
            None => return Ok(false),
        };
        let line = self.line;
        match ch {
            c if c.is_ascii_digit() => self.lex_number()?,
            '.' if self.peek_at(1).map(|d| d.is_ascii_digit()).unwrap_or(false) => {
                self.lex_real_from_dot()?
            }
            '\'' | '"' => self.lex_string()?,
            '@' => self.lex_embedded_string()?,
            '<' if self.peek_at(1) == Some('%') => {
                self.bump();
                self.bump();
                self.lex_octet()?;
            }
            '/' if self.regex_allowed() => self.lex_regex()?,
            c if is_ident_start(c) => self.lex_ident(),
            _ => {
                self.lex_punct(line)?;
            }
        }
        Ok(true)
    }

    fn skip_trivia(&mut self) -> Result<(), CompileError> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_at(1) == Some('*') => {
                    let start_line = self.line;
                    self.bump();
                    self.bump();
                    // Reference TJS2 allows nested block comments (e.g. the
                    // `/*+++` ... nested `/*+++ ... +++*/` ... `+++*/` pattern
                    // used by some scripts).
                    let mut depth = 1usize;
                    while depth > 0 {
                        let c = match self.bump() {
                            Some(c) => c,
                            None => {
                                return Err(CompileError::new(
                                    start_line,
                                    "unterminated block comment",
                                ))
                            }
                        };
                        if c == '/' && self.peek() == Some('*') {
                            self.bump();
                            depth += 1;
                        } else if c == '*' && self.peek() == Some('/') {
                            self.bump();
                            depth -= 1;
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// `<% xx xx ... %>` octet literal (original `TJSParseOctet`).
    fn lex_octet(&mut self) -> Result<(), CompileError> {
        let start_line = self.line;
        let mut buf: Vec<u8> = Vec::new();
        let mut leading = true;
        let mut cur: u8 = 0;
        loop {
            // Skip whitespace and comments inside the literal.
            loop {
                match self.peek() {
                    Some(c) if c.is_whitespace() => {
                        self.bump();
                    }
                    Some('/') if self.peek_at(1) == Some('/') => {
                        while let Some(c) = self.peek() {
                            if c == '\n' {
                                break;
                            }
                            self.bump();
                        }
                    }
                    Some('/') if self.peek_at(1) == Some('*') => {
                        self.bump();
                        self.bump();
                        let mut depth = 1usize;
                        while depth > 0 {
                            let c = match self.bump() {
                                Some(c) => c,
                                None => {
                                    return Err(CompileError::new(
                                        start_line,
                                        "unterminated octet literal",
                                    ))
                                }
                            };
                            if c == '/' && self.peek() == Some('*') {
                                self.bump();
                                depth += 1;
                            } else if c == '*' && self.peek() == Some('/') {
                                self.bump();
                                depth -= 1;
                            }
                        }
                    }
                    _ => break,
                }
            }
            let ch = match self.peek() {
                Some(c) => c,
                None => {
                    return Err(CompileError::new(start_line, "unterminated octet literal"))
                }
            };
            if ch == '%' && self.peek_at(1) == Some('>') {
                self.bump();
                self.bump();
                if !leading {
                    buf.push(cur);
                }
                self.push(Tok::OctetLit(buf));
                return Ok(());
            }
            if let Some(n) = ch.to_digit(16) {
                self.bump();
                if leading {
                    cur = n as u8;
                    leading = false;
                } else {
                    cur = (cur << 4) + n as u8;
                    buf.push(cur);
                    leading = true;
                }
            } else if !leading && ch == ',' {
                self.bump();
                buf.push(cur);
                leading = true;
            } else {
                return Err(CompileError::new(start_line, "invalid octet literal"));
            }
        }
    }

    fn lex_number(&mut self) -> Result<(), CompileError> {
        let start = self.pos;
        if self.peek() == Some('0') && matches!(self.peek_at(1), Some('b') | Some('B')) {
            // Binary integer literal (`0b1010`, supported by reference TJS2).
            self.bump();
            self.bump();
            let mut v: i64 = 0;
            let mut any = false;
            while let Some(c) = self.peek() {
                match c {
                    '0' | '1' => {
                        any = true;
                        v = v.wrapping_mul(2).wrapping_add((c as u8 - b'0') as i64);
                        self.bump();
                    }
                    _ => break,
                }
            }
            if !any {
                return Err(self.err("invalid binary literal"));
            }
            self.push(Tok::Int(v));
            return Ok(());
        }
        if self.peek() == Some('0') && matches!(self.peek_at(1), Some('x') | Some('X')) {
            self.bump();
            self.bump();
            let mut digits = String::new();
            let mut frac_digits = 0i64;
            let mut int_digits = 0i64;
            let mut has_point = false;
            let mut hex_exp: Option<i64> = None;
            loop {
                match self.peek() {
                    Some(c) if c.is_ascii_hexdigit() && hex_exp.is_none() => {
                        digits.push(c);
                        if has_point {
                            frac_digits += 1;
                        } else {
                            int_digits += 1;
                        }
                        self.bump();
                    }
                    Some('.') if !has_point && hex_exp.is_none() => {
                        has_point = true;
                        self.bump();
                    }
                    Some('p') | Some('P')
                        if hex_exp.is_none() && !digits.is_empty() =>
                    {
                        self.bump();
                        let mut neg = false;
                        if matches!(self.peek(), Some('+') | Some('-')) {
                            neg = self.peek() == Some('-');
                            self.bump();
                        }
                        while matches!(self.peek(), Some(' ') | Some('\t')) {
                            self.bump();
                        }
                        let mut ev: i64 = 0;
                        let mut any = false;
                        while let Some(c) = self.peek() {
                            if c.is_ascii_digit() {
                                any = true;
                                ev = ev.saturating_mul(10).saturating_add((c as u8 - b'0') as i64);
                                self.bump();
                            } else {
                                break;
                            }
                        }
                        if !any {
                            return Err(self.err("invalid hexadecimal real literal"));
                        }
                        if neg {
                            ev = -ev;
                        }
                        hex_exp = Some(ev);
                    }
                    _ => break,
                }
            }
            if digits.is_empty() && !has_point {
                return Err(self.err("invalid hexadecimal literal"));
            }
            if has_point || hex_exp.is_some() {
                let mut mant = 0f64;
                for c in digits.chars() {
                    let d = c.to_digit(16).unwrap_or(0) as f64;
                    mant = mant * 16.0 + d;
                }
                if mant == 0.0 {
                    self.push(Tok::Real(0.0));
                    return Ok(());
                }
                let mut exp2 = hex_exp.unwrap_or(0).saturating_sub(frac_digits.saturating_mul(4));
                let _ = int_digits;
                let v = if exp2 > 1024 {
                    f64::INFINITY
                } else if exp2 < -1075 {
                    0.0
                } else {
                    while exp2 > 0 {
                        let step = exp2.min(1023);
                        mant *= 2f64.powi(step as i32);
                        exp2 -= step;
                        if !mant.is_finite() {
                            break;
                        }
                    }
                    while exp2 < 0 {
                        let step = (-exp2).min(1023);
                        mant *= 2f64.powi(-(step as i32));
                        exp2 += step;
                    }
                    mant
                };
                self.push(Tok::Real(v));
                return Ok(());
            }
            let mut v: i64 = 0;
            for c in digits.chars() {
                let d = c.to_digit(16).unwrap_or(0) as i64;
                v = v.wrapping_mul(16).wrapping_add(d);
            }
            self.push(Tok::Int(v));
            return Ok(());
        }

        let mut is_real = false;
        while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            self.bump();
        }
        if self.peek() == Some('.') {
            // TJS2 accepts a trailing decimal point (`1.`).
            is_real = true;
            self.bump();
            while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                self.bump();
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            is_real = true;
            self.bump();
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.bump();
            }
            while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                self.bump();
            }
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        if is_real {
            let v: f64 = text
                .parse()
                .map_err(|_| self.err(format!("invalid real literal '{}'", text)))?;
            self.push(Tok::Real(v));
        } else {
            // Reference `TJSParseDecimalInteger` accumulates digits into a
            // signed 64-bit integer, so literals past `i64::MAX` wrap modulo
            // 2^64 instead of failing to compile (`9223372036854775808` is
            // used by scripts as `0x8000000000000000` / `INT64_MIN`).
            let mut v: i64 = 0;
            for c in text.bytes() {
                v = v.wrapping_mul(10).wrapping_add((c - b'0') as i64);
            }
            self.push(Tok::Int(v));
        }
        Ok(())
    }

    fn lex_real_from_dot(&mut self) -> Result<(), CompileError> {
        let start = self.pos;
        self.bump(); // '.'
        while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            self.bump();
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            self.bump();
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.bump();
            }
            while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                self.bump();
            }
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        let v: f64 = text
            .parse()
            .map_err(|_| self.err(format!("invalid real literal '{}'", text)))?;
        self.push(Tok::Real(v));
        Ok(())
    }

    fn regex_allowed(&self) -> bool {
        match self.out.last().map(|t| &t.tok) {
            None => true,
            Some(t) => matches!(
                t,
                Tok::LParen
                    | Tok::LBracket
                    | Tok::LBrace
                    | Tok::PercentLBracket
                    | Tok::Comma
                    | Tok::Semi
                    | Tok::Colon
                    | Tok::Question
                    | Tok::Assign
                    | Tok::Eq
                    | Tok::Neq
                    | Tok::StrictEq
                    | Tok::StrictNeq
                    | Tok::Lt
                    | Tok::Le
                    | Tok::Gt
                    | Tok::Ge
                    | Tok::Plus
                    | Tok::Minus
                    | Tok::Star
                    | Tok::Slash
                    | Tok::Percent
                    | Tok::Backslash
                    | Tok::Bang
                    | Tok::Tilde
                    | Tok::AndAnd
                    | Tok::OrOr
                    | Tok::Amp
                    | Tok::Pipe
                    | Tok::Caret
                    | Tok::Shl
                    | Tok::Shr
                    | Tok::Ushr
                    | Tok::PlusEq
                    | Tok::MinusEq
                    | Tok::StarEq
                    | Tok::SlashEq
                    | Tok::PercentEq
                    | Tok::AmpEq
                    | Tok::PipeEq
                    | Tok::CaretEq
                    | Tok::ShlEq
                    | Tok::ShrEq
                    | Tok::UshrEq
                    | Tok::Swap
                    | Tok::Return
                    | Tok::Throw
                    | Tok::Case
                    | Tok::Delete
                    | Tok::Invalidate
                    | Tok::Typeof
                    | Tok::New
                    | Tok::Instanceof
                    | Tok::InContextOf
                    | Tok::Do
                    | Tok::Else
                    | Tok::If
                    | Tok::While
                    | Tok::Ellipsis
            ),
        }
    }

    fn lex_regex(&mut self) -> Result<(), CompileError> {
        let start_line = self.line;
        self.bump(); // '/'
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            match self.bump() {
                None => {
                    return Err(CompileError::new(
                        start_line,
                        "unterminated regular expression literal",
                    ))
                }
                Some('\n') => {
                    return Err(CompileError::new(
                        start_line,
                        "unterminated regular expression literal",
                    ))
                }
                Some('\\') => {
                    pattern.push('\\');
                    let next = self.bump().ok_or_else(|| {
                        CompileError::new(start_line, "unterminated regular expression literal")
                    })?;
                    pattern.push(next);
                }
                Some('[') => {
                    in_class = true;
                    pattern.push('[');
                }
                Some(']') => {
                    in_class = false;
                    pattern.push(']');
                }
                Some('/') if !in_class => break,
                Some(c) => pattern.push(c),
            }
        }
        let mut flags = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphabetic() {
                flags.push(c);
                self.bump();
            } else {
                break;
            }
        }
        self.push(Tok::Regex(pattern, flags));
        Ok(())
    }

    fn lex_string(&mut self) -> Result<(), CompileError> {
        let quote = self.bump().unwrap();
        let start_line = self.line;
        let (s, _) = self.read_string_segment(quote, false, start_line)?;
        self.push(Tok::Str(s));
        Ok(())
    }

    /// Read one literal segment of a string. In embeddable mode (`@"..."`)
    /// stops before `${` or `&` interpolation expressions.
    fn read_string_segment(
        &mut self,
        quote: char,
        interp: bool,
        start_line: u32,
    ) -> Result<(String, StrSegmentEnd), CompileError> {
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return Err(CompileError::new(start_line, "unterminated string literal")),
                Some(c) if c == quote => {
                    // TJS2 combines adjacent string literals with the same
                    // quote character separated only by whitespace
                    // (`TJSInternalParseString`).
                    let mut j = self.pos;
                    while let Some(w) = self.chars.get(j).copied() {
                        if w.is_whitespace() {
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    if self.chars.get(j).copied() == Some(quote) {
                        while self.pos <= j {
                            self.bump();
                        }
                        continue;
                    }
                    return Ok((s, StrSegmentEnd::Quote));
                }
                Some('\n') => {
                    // TJS2 string literals may span lines; the newline is
                    // kept as part of the string (KAG3 files rely on this
                    // for embedded script blocks).
                    s.push('\n');
                }
                Some('$') if interp && self.peek() == Some('{') => {
                    self.bump();
                    return Ok((s, StrSegmentEnd::InterpBrace));
                }
                Some('&') if interp => {
                    return Ok((s, StrSegmentEnd::InterpAmp));
                }
                Some('\\') => {
                    let esc = self
                        .bump()
                        .ok_or_else(|| CompileError::new(start_line, "unterminated escape"))?;
                    match esc {
                        'a' => s.push('\u{0007}'),
                        'b' => s.push('\u{0008}'),
                        'f' => s.push('\u{000c}'),
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        'v' => s.push('\u{000b}'),
                        '0' => {
                            // TJS2 treats `\0` as an octal escape and consumes
                            // following octal digits.
                            let mut v = 0u32;
                            while let Some(d) = self.peek() {
                                if ('0'..='7').contains(&d) {
                                    self.bump();
                                    v = v.wrapping_mul(8).wrapping_add(d as u32 - '0' as u32);
                                } else {
                                    break;
                                }
                            }
                            if let Some(ch) = char::from_u32(v & 0xFFFF) {
                                s.push(ch);
                            }
                        }
                        '\\' => s.push('\\'),
                        '\'' => s.push('\''),
                        '"' => s.push('"'),
                        'x' | 'X' => {
                            // TJS2 parses up to sizeof(tjs_wchar)*2 (4) hex
                            // digits after `\x`; e.g. '\x879b' is U+879B.
                            let mut v = 0u32;
                            let mut count = 0;
                            while count < 4 {
                                let Some(h) = self.peek() else { break };
                                let Some(d) = h.to_digit(16) else { break };
                                self.bump();
                                v = v * 16 + d;
                                count += 1;
                            }
                            if let Some(ch) = char::from_u32(v) {
                                s.push(ch);
                            }
                        }
                        'u' => {
                            let mut v = 0u32;
                            for _ in 0..4 {
                                let h = self
                                    .bump()
                                    .ok_or_else(|| self.err("unterminated \\u escape"))?;
                                v = v * 16
                                    + h.to_digit(16)
                                        .ok_or_else(|| self.err("invalid \\u escape"))?;
                            }
                            if let Some(ch) = char::from_u32(v) {
                                s.push(ch);
                            }
                        }
                        other => {
                            // TJS2 keeps unknown escapes as the escaped char.
                            s.push(other);
                        }
                    }
                }
                Some(c) => s.push(c),
            }
        }
    }

    /// `@"text ${expr} more"` / `@'text &expr; more'` embeddable expression
    /// string (`tTJSInternalParseString` + lexer embeddable-expression mode).
    /// Expands to `( "text " + string( expr ) + " more" )`.
    fn lex_embedded_string(&mut self) -> Result<(), CompileError> {
        let start_line = self.line;
        self.bump(); // '@'
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.bump();
        }
        let quote = match self.peek() {
            Some(q @ ('\'' | '"')) => q,
            _ => return Err(CompileError::new(start_line, "unexpected character '@'")),
        };
        self.bump();
        self.push(Tok::LParen);
        let mut need_plus = false;
        loop {
            let (lit, end) = self.read_string_segment(quote, true, start_line)?;
            if !lit.is_empty() {
                if need_plus {
                    self.push(Tok::Plus);
                }
                self.push(Tok::Str(lit));
                need_plus = true;
            }
            match end {
                StrSegmentEnd::Quote => break,
                StrSegmentEnd::InterpBrace | StrSegmentEnd::InterpAmp => {
                    if need_plus {
                        self.push(Tok::Plus);
                    }
                    self.push(Tok::StringKw);
                    self.push(Tok::LParen);
                    self.lex_embedded_expr(end, start_line)?;
                    self.push(Tok::RParen);
                    need_plus = true;
                }
            }
        }
        self.push(Tok::RParen);
        Ok(())
    }

    /// Lex the expression inside `${...}` or `&...;` until the matching
    /// terminator at the same nesting level.
    fn lex_embedded_expr(
        &mut self,
        end: StrSegmentEnd,
        start_line: u32,
    ) -> Result<(), CompileError> {
        let mut depth: i32 = if matches!(end, StrSegmentEnd::InterpBrace) {
            1
        } else {
            0
        };
        loop {
            let first = self.out.len();
            if !self.lex_one_token()? {
                return Err(CompileError::new(
                    start_line,
                    "unterminated embedded expression string",
                ));
            }
            let mut stop: Option<usize> = None;
            let mut i = first;
            while i < self.out.len() {
                match &self.out[i].tok {
                    Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                    Tok::RParen | Tok::RBracket => depth -= 1,
                    Tok::RBrace => {
                        depth -= 1;
                        if matches!(end, StrSegmentEnd::InterpBrace) && depth == 0 {
                            stop = Some(i);
                            break;
                        }
                    }
                    Tok::Semi
                        if matches!(end, StrSegmentEnd::InterpAmp) && depth == 0 =>
                    {
                        stop = Some(i);
                        break;
                    }
                    _ => {}
                }
                i += 1;
            }
            if let Some(idx) = stop {
                self.out.truncate(idx);
                return Ok(());
            }
        }
    }

    fn lex_ident(&mut self) {
        let start = self.pos;
        while self.peek().map(is_ident_continue).unwrap_or(false) {
            self.bump();
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        let tok = match text.as_str() {
            "var" => Tok::Var,
            "const" => Tok::Const,
            "debugger" => Tok::Debugger,
            "function" => Tok::Function,
            "class" => Tok::Class,
            "if" => Tok::If,
            "else" => Tok::Else,
            "while" => Tok::While,
            "do" => Tok::Do,
            "for" => Tok::For,
            "return" => Tok::Return,
            "break" => Tok::Break,
            "continue" => Tok::Continue,
            "try" => Tok::Try,
            "catch" => Tok::Catch,
            "finally" => Tok::Finally,
            "throw" => Tok::Throw,
            "new" => Tok::New,
            "this" => Tok::This,
            "void" => Tok::Void,
            "null" => Tok::Null,
            "true" => Tok::True,
            "false" => Tok::False,
            "typeof" => Tok::Typeof,
            "extends" => Tok::Extends,
            "super" => Tok::Super,
            "instanceof" => Tok::Instanceof,
            "delete" => Tok::Delete,
            "invalidate" => Tok::Invalidate,
            "isvalid" => Tok::IsValid,
            "incontextof" => Tok::InContextOf,
            "with" => Tok::With,
            "switch" => Tok::Switch,
            "case" => Tok::Case,
            "default" => Tok::Default,
            "property" => Tok::Property,
            "getter" => Tok::Getter,
            "setter" => Tok::Setter,
            "int" => Tok::IntKw,
            "real" => Tok::RealKw,
            "string" => Tok::StringKw,
            "octet" => Tok::OctetKw,
            _ => Tok::Ident(text),
        };
        self.push(tok);
    }

    fn lex_punct(&mut self, line: u32) -> Result<(), CompileError> {
        let c = self.bump().unwrap();
        let next = self.peek();
        let tok = match c {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            '[' => Tok::LBracket,
            ']' => Tok::RBracket,
            '#' => Tok::Sharp,
            '$' => Tok::Dollar,
            ';' => Tok::Semi,
            ',' => Tok::Comma,
            ':' => Tok::Colon,
            '?' => Tok::Question,
            '~' => Tok::Tilde,
            '.' => {
                if next == Some('.') && self.peek_at(1) == Some('.') {
                    self.bump();
                    self.bump();
                    Tok::Ellipsis
                } else {
                    Tok::Dot
                }
            }
            '%' => {
                if next == Some('[') {
                    self.bump();
                    Tok::PercentLBracket
                } else if next == Some('=') {
                    self.bump();
                    Tok::PercentEq
                } else {
                    Tok::Percent
                }
            }
            '+' => match next {
                Some('+') => {
                    self.bump();
                    Tok::PlusPlus
                }
                Some('=') => {
                    self.bump();
                    Tok::PlusEq
                }
                _ => Tok::Plus,
            },
            '-' => match next {
                Some('-') => {
                    self.bump();
                    Tok::MinusMinus
                }
                Some('=') => {
                    self.bump();
                    Tok::MinusEq
                }
                _ => Tok::Minus,
            },
            '*' => {
                if next == Some('=') {
                    self.bump();
                    Tok::StarEq
                } else {
                    Tok::Star
                }
            }
            '/' => {
                if next == Some('=') {
                    self.bump();
                    Tok::SlashEq
                } else {
                    Tok::Slash
                }
            }
            '\\' => {
                if next == Some('=') {
                    self.bump();
                    Tok::BackslashEq
                } else {
                    Tok::Backslash
                }
            }
            '!' => match next {
                Some('=') => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Tok::StrictNeq
                    } else {
                        Tok::Neq
                    }
                }
                _ => Tok::Bang,
            },
            '=' => match next {
                Some('=') => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Tok::StrictEq
                    } else {
                        Tok::Eq
                    }
                }
                Some('>') => {
                    // TJS2 lexes `=>` as a synonym for comma (`T_COMMA`).
                    self.bump();
                    Tok::Comma
                }
                _ => Tok::Assign,
            },
            '<' => match next {
                Some('-') if self.peek_at(1) == Some('>') => {
                    self.bump();
                    self.bump();
                    Tok::Swap
                }
                Some('<') => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Tok::ShlEq
                    } else {
                        Tok::Shl
                    }
                }
                Some('=') => {
                    self.bump();
                    Tok::Le
                }
                _ => Tok::Lt,
            },
            '>' => match next {
                Some('>') => {
                    self.bump();
                    if self.peek() == Some('>') {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Tok::UshrEq
                        } else {
                            Tok::Ushr
                        }
                    } else if self.peek() == Some('=') {
                        self.bump();
                        Tok::ShrEq
                    } else {
                        Tok::Shr
                    }
                }
                Some('=') => {
                    self.bump();
                    Tok::Ge
                }
                _ => Tok::Gt,
            },
            '&' => match next {
                Some('&') => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Tok::AndAndEq
                    } else {
                        Tok::AndAnd
                    }
                }
                Some('=') => {
                    self.bump();
                    Tok::AmpEq
                }
                _ => Tok::Amp,
            },
            '|' => match next {
                Some('|') => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Tok::OrOrEq
                    } else {
                        Tok::OrOr
                    }
                }
                Some('=') => {
                    self.bump();
                    Tok::PipeEq
                }
                _ => Tok::Pipe,
            },
            '^' => {
                if next == Some('=') {
                    self.bump();
                    Tok::CaretEq
                } else {
                    Tok::Caret
                }
            }
            other => {
                return Err(CompileError::new(
                    line,
                    format!("unexpected character '{}'", other),
                ))
            }
        };
        self.push(tok);
        Ok(())
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic() || !c.is_ascii()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric() || !c.is_ascii()
}
