//! TJS2 conditional-compilation preprocessor.
//!
//! Matches the original `tjsCompileControl.cpp` + `ProcessPPStatement` /
//! `SkipUntil_endif` behaviour in `tjsLex.cpp`:
//!
//! * `@if (expr)` — evaluate an integer expression; when it is zero, skip the
//!   source text up to the matching `@endif` (nested `@if`/`@set`/`@endif` are
//!   tracked while skipping, comments and strings are ignored);
//! * `@set (expr)` — evaluate an expression for its side effects (PP variable
//!   assignment, e.g. `@set(foo = 1)`);
//! * `@endif` — close an active `@if`.
//!
//! The PP expression language is the original one: 32-bit integers, `+ - * / %`,
//! `& | ^`, `<<`/`>>` are not in the original grammar (only the operators listed
//! in `tjsCompileControl.cpp`), `! && ||`, comparisons, `=`, `,`, parentheses
//! and identifiers naming PP variables (undefined variables read as 0). The
//! predefined variable `version` holds the TJS version hex value.
//!
//! The pass keeps the character count / newline positions of the input: every
//! directive and every skipped character is replaced by a space, so the lexer
//! still reports original line numbers.

use std::collections::HashMap;

use crate::CompileError;

/// TJS2 version hex (`major * 0x1000000 + minor * 0x10000 + release`, 2.4.28).
pub const TJS_VERSION_HEX: i64 = 2 * 0x100_0000 + 4 * 0x1_0000 + 28;

/// Preprocessor variables (reference `tTJS::PPValues`). They belong to one
/// script engine (VM) and persist across compilations in that VM, so
/// `@set (APPEND_EXTENTION = 1)` affects later scripts. A new VM starts with
/// a fresh table: variables must not leak across game sessions in one process.
#[derive(Clone, Debug)]
pub struct PpVars {
    vars: HashMap<String, i64>,
}

impl Default for PpVars {
    fn default() -> Self {
        let mut vars = HashMap::new();
        vars.insert("version".to_string(), TJS_VERSION_HEX);
        Self { vars }
    }
}

/// Preprocess `src`, returning source of the same length with directives and
/// inactive conditional blocks blanked out (newlines preserved).
pub fn preprocess(src: &str) -> Result<String, CompileError> {
    preprocess_with_pp(src, &mut PpVars::default())
}

/// Like [`preprocess`], using the script engine's persistent PP variables.
pub fn preprocess_with_pp(src: &str, pp: &mut PpVars) -> Result<String, CompileError> {
    preprocess_with_vars(src, &mut pp.vars)
}

fn preprocess_with_vars(
    src: &str,
    vars: &mut HashMap<String, i64>,
) -> Result<String, CompileError> {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    // Same length as input; newlines stay, everything else starts as a space.
    let mut out: Vec<char> = chars
        .iter()
        .map(|&c| if c == '\n' || c == '\r' { c } else { ' ' })
        .collect();

    let mut i = 0usize;
    let mut line = 1u32;
    let mut if_depth: u32 = 0;

    while i < n {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        // Line comment: copy verbatim up to the newline.
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                out[i] = chars[i];
                i += 1;
            }
            continue;
        }
        // Block comment: copy verbatim through `*/`.
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            out[i] = chars[i];
            out[i + 1] = chars[i + 1];
            i += 2;
            while i < n {
                if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    out[i] = chars[i];
                    out[i + 1] = chars[i + 1];
                    i += 2;
                    break;
                }
                if chars[i] == '\n' {
                    line += 1;
                    i += 1;
                    continue;
                }
                out[i] = chars[i];
                i += 1;
            }
            continue;
        }
        // String literal: copy verbatim (TJS2 strings may span lines).
        if c == '\'' || c == '"' {
            let quote = c;
            out[i] = c;
            i += 1;
            while i < n {
                let ch = chars[i];
                out[i] = ch;
                if ch == '\\' && i + 1 < n {
                    i += 1;
                    if chars[i] == '\n' {
                        line += 1;
                    }
                    out[i] = chars[i];
                    i += 1;
                    continue;
                }
                if ch == '\n' {
                    line += 1;
                }
                i += 1;
                if ch == quote {
                    break;
                }
            }
            continue;
        }
        // Directives.
        if c == '@' {
            match parse_directive(&chars, i, line)? {
                Some(Directive::If { expr, end }) => {
                    let v = eval_pp(&expr, vars, line)?;
                    if v != 0 {
                        if_depth += 1;
                        i = end;
                    } else {
                        i = skip_until_endif(&chars, end, line)?;
                    }
                    continue;
                }
                Some(Directive::Set { expr, end }) => {
                    eval_pp(&expr, vars, line)?;
                    i = end;
                    continue;
                }
                Some(Directive::Endif { end }) => {
                    if if_depth == 0 {
                        return Err(CompileError::new(line, "@endif without matching @if"));
                    }
                    if_depth -= 1;
                    i = end;
                    continue;
                }
                None => {
                    // Not a preprocessing directive: leave the '@' for the
                    // lexer (it will reject unsupported embedded expressions).
                    out[i] = c;
                    i += 1;
                    continue;
                }
            }
        }
        out[i] = c;
        i += 1;
    }

    if if_depth > 0 {
        return Err(CompileError::new(line, "unterminated @if (missing @endif)"));
    }
    Ok(out.into_iter().collect())
}

enum Directive {
    If { expr: String, end: usize },
    Set { expr: String, end: usize },
    Endif { end: usize },
}

fn parse_directive(
    chars: &[char],
    at: usize,
    line: u32,
) -> Result<Option<Directive>, CompileError> {
    let n = chars.len();
    let starts_with = |pat: &str| -> bool {
        let m = pat.chars().count();
        at + 1 + m <= n && chars[at + 1..at + 1 + m].iter().copied().eq(pat.chars())
    };
    if starts_with("endif") {
        return Ok(Some(Directive::Endif { end: at + 1 + 5 }));
    }
    if starts_with("if") {
        let (expr, end) = parse_parens(chars, at + 1 + 2, line, "@if")?;
        return Ok(Some(Directive::If { expr, end }));
    }
    if starts_with("set") {
        let (expr, end) = parse_parens(chars, at + 1 + 3, line, "@set")?;
        return Ok(Some(Directive::Set { expr, end }));
    }
    Ok(None)
}

/// Parse `( ... )` starting at `start` (after optional whitespace).
fn parse_parens(
    chars: &[char],
    start: usize,
    line: u32,
    kw: &str,
) -> Result<(String, usize), CompileError> {
    let n = chars.len();
    let mut k = start;
    while k < n && chars[k].is_whitespace() {
        k += 1;
    }
    if k >= n || chars[k] != '(' {
        return Err(CompileError::new(
            line,
            format!("expected '(' after {}", kw),
        ));
    }
    k += 1;
    let mut depth = 1u32;
    let mut expr = String::new();
    while k < n {
        let c = chars[k];
        if c == '(' {
            depth += 1;
            expr.push(c);
        } else if c == ')' {
            depth -= 1;
            if depth == 0 {
                return Ok((expr, k + 1));
            }
            expr.push(c);
        } else {
            expr.push(c);
        }
        k += 1;
    }
    Err(CompileError::new(
        line,
        format!("unterminated {} (...) expression", kw),
    ))
}

/// Skip text from `start` to the matching `@endif` (tracking nested directives,
/// comments and strings). Returns the index right after `@endif`.
fn skip_until_endif(chars: &[char], start: usize, if_line: u32) -> Result<usize, CompileError> {
    let n = chars.len();
    let mut i = start;
    let mut depth = 1u32;
    while i < n {
        let c = chars[i];
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i < n {
                if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            i += 1;
            while i < n {
                let ch = chars[i];
                if ch == '\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                i += 1;
                if ch == quote {
                    break;
                }
            }
            continue;
        }
        if c == '@' {
            // `parse_directive` only needs the line for error messages; while
            // skipping we never evaluate expressions.
            match parse_directive(chars, i, if_line)? {
                Some(Directive::If { end, .. }) => {
                    depth += 1;
                    i = end;
                    continue;
                }
                Some(Directive::Set { end, .. }) => {
                    i = end;
                    continue;
                }
                Some(Directive::Endif { end }) => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(end);
                    }
                    i = end;
                    continue;
                }
                None => {}
            }
        }
        i += 1;
    }
    Err(CompileError::new(
        if_line,
        "unterminated @if (missing @endif)",
    ))
}

// ---------------------------------------------------------------------------
// PP expression evaluator (matches tjsCompileControl.cpp)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(i64),
    Ident(String),
    LParen,
    RParen,
    Comma,
    Assign,
    Eq,
    Neq,
    OrOr,
    AndAnd,
    Or,
    And,
    Xor,
    Lt,
    Gt,
    Le,
    Ge,
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    Not,
    End,
}

fn eval_pp(expr: &str, vars: &mut HashMap<String, i64>, line: u32) -> Result<i64, CompileError> {
    let chars: Vec<char> = expr.chars().collect();
    let mut ev = Evaluator {
        chars: &chars,
        pos: 0,
        cur: Tok::End,
        vars,
        line,
    };
    ev.advance()?;
    let v = ev.parse_at(0)?;
    if ev.cur != Tok::End {
        return Err(CompileError::new(line, "unexpected token in preprocessor expression"));
    }
    Ok(v)
}

struct Evaluator<'a> {
    chars: &'a [char],
    pos: usize,
    cur: Tok,
    vars: &'a mut HashMap<String, i64>,
    line: u32,
}

impl<'a> Evaluator<'a> {
    fn err(&self, msg: impl Into<String>) -> CompileError {
        CompileError::new(self.line, msg)
    }

    fn advance(&mut self) -> Result<(), CompileError> {
        self.cur = self.next_tok()?;
        Ok(())
    }

    fn next_tok(&mut self) -> Result<Tok, CompileError> {
        while self.pos < self.chars.len()
            && matches!(self.chars[self.pos], ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b')
        {
            self.pos += 1;
        }
        if self.pos >= self.chars.len() {
            return Ok(Tok::End);
        }
        let c = self.chars[self.pos];
        let next = self.chars.get(self.pos + 1).copied();
        match c {
            '(' => {
                self.pos += 1;
                Ok(Tok::LParen)
            }
            ')' => {
                self.pos += 1;
                Ok(Tok::RParen)
            }
            ',' => {
                self.pos += 1;
                Ok(Tok::Comma)
            }
            '+' => {
                self.pos += 1;
                Ok(Tok::Plus)
            }
            '-' => {
                self.pos += 1;
                Ok(Tok::Minus)
            }
            '*' => {
                self.pos += 1;
                Ok(Tok::Mul)
            }
            '/' => {
                self.pos += 1;
                Ok(Tok::Div)
            }
            '%' => {
                self.pos += 1;
                Ok(Tok::Mod)
            }
            '^' => {
                self.pos += 1;
                Ok(Tok::Xor)
            }
            '=' => {
                if next == Some('=') {
                    self.pos += 2;
                    Ok(Tok::Eq)
                } else {
                    self.pos += 1;
                    Ok(Tok::Assign)
                }
            }
            '!' => {
                if next == Some('=') {
                    self.pos += 2;
                    Ok(Tok::Neq)
                } else {
                    self.pos += 1;
                    Ok(Tok::Not)
                }
            }
            '|' => {
                if next == Some('|') {
                    self.pos += 2;
                    Ok(Tok::OrOr)
                } else {
                    self.pos += 1;
                    Ok(Tok::Or)
                }
            }
            '&' => {
                if next == Some('&') {
                    self.pos += 2;
                    Ok(Tok::AndAnd)
                } else {
                    self.pos += 1;
                    Ok(Tok::And)
                }
            }
            '<' => {
                if next == Some('=') {
                    self.pos += 2;
                    Ok(Tok::Le)
                } else {
                    self.pos += 1;
                    Ok(Tok::Lt)
                }
            }
            '>' => {
                if next == Some('=') {
                    self.pos += 2;
                    Ok(Tok::Ge)
                } else {
                    self.pos += 1;
                    Ok(Tok::Gt)
                }
            }
            '0'..='9' => {
                let start = self.pos;
                let value: i64 = if c == '0' && matches!(next, Some('x') | Some('X')) {
                    self.pos += 2;
                    let hex_start = self.pos;
                    while self.pos < self.chars.len()
                        && self.chars[self.pos].is_ascii_hexdigit()
                    {
                        self.pos += 1;
                    }
                    if self.pos == hex_start {
                        return Err(self.err("invalid hex number in preprocessor expression"));
                    }
                    let s: String = self.chars[hex_start..self.pos].iter().collect();
                    u64::from_str_radix(&s, 16)
                        .map_err(|_| self.err("number out of range"))? as i64
                } else {
                    while self.pos < self.chars.len()
                        && self.chars[self.pos].is_ascii_digit()
                    {
                        self.pos += 1;
                    }
                    let s: String = self.chars[start..self.pos].iter().collect();
                    s.parse::<i64>().map_err(|_| self.err("number out of range"))?
                };
                // 32-bit int semantics of the original evaluator.
                Ok(Tok::Num(value as i32 as i64))
            }
            c if c.is_ascii_alphabetic() || !c.is_ascii() || c == '_' => {
                // Reference `TJS_iswalpha` treats every multi-byte (non-ASCII)
                // character as an alphabetic identifier character.
                let start = self.pos;
                while self.pos < self.chars.len() {
                    let ch = self.chars[self.pos];
                    if ch.is_ascii_alphanumeric() || !ch.is_ascii() || ch == '_' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let s: String = self.chars[start..self.pos].iter().collect();
                Ok(Tok::Ident(s))
            }
            other => Err(self.err(format!(
                "unexpected character '{}' in preprocessor expression",
                other
            ))),
        }
    }

    fn parse_unary(&mut self) -> Result<i64, CompileError> {
        match self.cur.clone() {
            Tok::Not | Tok::Plus | Tok::Minus => {
                let op = self.cur.clone();
                self.advance()?;
                let v = self.parse_unary()?;
                Ok(match op {
                    Tok::Not => {
                        if v != 0 {
                            0
                        } else {
                            1
                        }
                    }
                    Tok::Plus => v,
                    Tok::Minus => (0i32.wrapping_sub(v as i32)) as i64,
                    _ => unreachable!(),
                })
            }
            Tok::Num(v) => {
                self.advance()?;
                Ok(v)
            }
            Tok::Ident(name) => {
                self.advance()?;
                if self.cur == Tok::Assign {
                    self.advance()?;
                    let value = self.parse_at(2)?;
                    self.vars.insert(name, value);
                    Ok(value)
                } else {
                    Ok(*self.vars.get(&name).unwrap_or(&0))
                }
            }
            Tok::LParen => {
                self.advance()?;
                let v = self.parse_at(0)?;
                if self.cur != Tok::RParen {
                    return Err(self.err("expected ')' in preprocessor expression"));
                }
                self.advance()?;
                Ok(v)
            }
            _ => Err(self.err("invalid preprocessor expression")),
        }
    }

    fn parse_at(&mut self, min_prec: u8) -> Result<i64, CompileError> {
        let mut left = self.parse_unary()?;
        loop {
            let prec = match self.cur {
                Tok::Comma => 1,
                Tok::OrOr => 3,
                Tok::AndAnd => 4,
                Tok::Or => 5,
                Tok::Xor => 6,
                Tok::And => 7,
                Tok::Eq | Tok::Neq => 8,
                Tok::Lt | Tok::Gt | Tok::Le | Tok::Ge => 9,
                Tok::Plus | Tok::Minus => 10,
                Tok::Mul | Tok::Div | Tok::Mod => 11,
                _ => 0,
            };
            if prec == 0 || prec < min_prec {
                break;
            }
            let op = self.cur.clone();
            self.advance()?;
            let right = self.parse_at(prec + 1)?;

            let a = left as i32 as u32;
            let b = right as i32 as u32;
            let li = left as i32;
            let ri = right as i32;
            left = match op {
                Tok::Comma => right,
                Tok::OrOr => (li != 0 || ri != 0) as i64,
                Tok::AndAnd => (li != 0 && ri != 0) as i64,
                Tok::Or => (a | b) as i32 as i64,
                Tok::Xor => (a ^ b) as i32 as i64,
                Tok::And => (a & b) as i32 as i64,
                Tok::Eq => (li == ri) as i64,
                Tok::Neq => (li != ri) as i64,
                Tok::Lt => (li < ri) as i64,
                Tok::Gt => (li > ri) as i64,
                Tok::Le => (li <= ri) as i64,
                Tok::Ge => (li >= ri) as i64,
                Tok::Plus => a.wrapping_add(b) as i32 as i64,
                Tok::Minus => a.wrapping_sub(b) as i32 as i64,
                Tok::Mul => a.wrapping_mul(b) as i32 as i64,
                Tok::Div => {
                    if ri == 0 || (li == i32::MIN && ri == -1) {
                        return Err(self.err("division by zero in preprocessor expression"));
                    }
                    (li / ri) as i64
                }
                Tok::Mod => {
                    if ri == 0 || (li == i32::MIN && ri == -1) {
                        return Err(self.err("division by zero in preprocessor expression"));
                    }
                    (li % ri) as i64
                }
                _ => unreachable!(),
            };
        }
        Ok(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pp(src: &str) -> String {
        preprocess(src).unwrap()
    }

    fn active_lines(src: &str) -> Vec<String> {
        pp(src)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    #[test]
    fn if_true_keeps_block_if_false_skips_it() {
        let src = "@if (1)\nvar a = 1;\n@endif\n@if (0)\nvar b = 2;\n@endif\nvar c = 3;\n";
        let lines = active_lines(src);
        assert_eq!(lines, vec!["var a = 1;", "var c = 3;"]);
    }

    #[test]
    fn nested_if_skipping_tracks_depth() {
        let src = "@if(0)\n@if(1)\nvar hidden = 1;\n@endif\n@if(0)\nvar hidden2 = 2;\n@endif\n@endif\nvar shown = 3;\n";
        let lines = active_lines(src);
        assert_eq!(lines, vec!["var shown = 3;"]);
    }

    #[test]
    fn pp_variables_persist_across_compilations() {
        let mut pp = PpVars::default();
        preprocess_with_pp("@set(TJS_PP_PERSIST_TEST = 1)\n", &mut pp).unwrap();
        let out = preprocess_with_pp(
            "@if (TJS_PP_PERSIST_TEST)\nvar persisted = 1;\n@endif\n",
            &mut pp,
        )
        .unwrap();
        let lines: Vec<String> = out
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(lines, vec!["var persisted = 1;"]);
    }

    #[test]
    fn pp_variables_are_isolated_between_engines() {
        let mut engine_a = PpVars::default();
        preprocess_with_pp("@set(TJS_PP_ISOLATION_TEST = 1)\n", &mut engine_a).unwrap();

        let mut engine_b = PpVars::default();
        let out = preprocess_with_pp(
            "@if (TJS_PP_ISOLATION_TEST)\nvar leaked = 1;\n@endif\n",
            &mut engine_b,
        )
        .unwrap();
        let lines: Vec<String> = out
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        assert!(lines.is_empty(), "PP vars leaked between engines: {:?}", lines);
    }

    #[test]
    fn pp_variables_and_set() {
        let src = "@set(x = 2 + 3 * 4)\n@if (x == 14)\nvar ok = x;\n@endif\n@if (x != 14)\nvar bad = 1;\n@endif\n";
        let lines = active_lines(src);
        assert_eq!(lines, vec!["var ok = x;"]);
    }

    #[test]
    fn undefined_variable_is_zero_and_version_is_defined() {
        let lines = active_lines(
            "@if (kirikiriz)\nvar no = 1;\n@endif\n@if (version > 0)\nvar yes = 1;\n@endif\n",
        );
        assert_eq!(lines, vec!["var yes = 1;"]);
    }

    #[test]
    fn directives_in_comments_and_strings_are_ignored() {
        let src = "// @if(0)\nvar a = \"@if(0)\";\n/*\n@endif\n@if(1)\n*/\nvar b = 1;\n";
        let lines = active_lines(src);
        assert!(lines.iter().any(|l| l.contains("var a")));
        assert!(lines.iter().any(|l| l.contains("var b")));
    }

    #[test]
    fn line_numbers_are_preserved() {
        let src = "@if(0)\nvar broken = ;\n@endif\n\nvar ok = 1;\n";
        let out = pp(src);
        assert_eq!(out.matches('\n').count(), src.matches('\n').count());
        assert_eq!(out.lines().count(), src.lines().count());
    }

    #[test]
    fn errors_for_unbalanced_directives() {
        assert!(preprocess("@endif\n").is_err());
        assert!(preprocess("@if(1)\nvar a = 1;\n").is_err());
        assert!(preprocess("@if(0)\nvar a = 1;\n").is_err());
    }
}
