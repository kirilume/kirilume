//! TJS2 subset parser (recursive descent + precedence climbing).

use crate::ast::{CallArg, Expr, MethodBody, Param, Stmt, SwitchCase};
use crate::bytecode::{BinOp, UnOp};
use crate::lexer::{Token, Tok};
use crate::CompileError;

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    /// True while parsing call argument expressions (enables `expr *`).
    allow_expand: bool,
}

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser {
            toks,
            pos: 0,
            allow_expand: false,
        }
    }

    fn peek(&self) -> &Tok {
        self.toks
            .get(self.pos)
            .map(|t| &t.tok)
            .unwrap_or(&Tok::Eof)
    }

    fn peek_tok(&self, offset: usize) -> Option<&Tok> {
        self.toks.get(self.pos + offset).map(|t| &t.tok)
    }

    fn line(&self) -> u32 {
        self.toks
            .get(self.pos.min(self.toks.len().saturating_sub(1)))
            .map(|t| t.line)
            .unwrap_or(1)
    }

    fn advance(&mut self) -> Tok {
        let t = self
            .toks
            .get(self.pos)
            .map(|t| t.tok.clone())
            .unwrap_or(Tok::Eof);
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn at(&self, t: &Tok) -> bool {
        std::mem::discriminant(self.peek()) == std::mem::discriminant(t)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &Tok, what: &str) -> Result<(), CompileError> {
        if self.eat(t) {
            Ok(())
        } else {
            Err(CompileError::new(
                self.line(),
                format!("expected {} but found {:?}", what, self.peek()),
            ))
        }
    }

    fn expect_ident(&mut self) -> Result<String, CompileError> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.advance();
                Ok(s)
            }
            other => Err(CompileError::new(
                self.line(),
                format!("expected identifier but found {:?}", other),
            )),
        }
    }

    /// Accept an identifier or a keyword used as a bare member name (e.g.
    /// `obj.delete` or `%[default: 1]`).
    fn expect_member_name(&mut self) -> Result<String, CompileError> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.advance();
                Ok(s)
            }
            other => match keyword_word(&other) {
                Some(w) => {
                    self.advance();
                    Ok(w.to_string())
                }
                None => Err(CompileError::new(
                    self.line(),
                    format!("expected identifier but found {:?}", other),
                )),
            },
        }
    }

    pub fn parse_program(&mut self) -> Result<Vec<Stmt>, CompileError> {
        let mut out = Vec::new();
        while !self.at(&Tok::Eof) {
            out.push(self.parse_stmt()?);
        }
        Ok(out)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, CompileError> {
        self.expect(&Tok::LBrace, "'{'")?;
        let mut out = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return Err(CompileError::new(self.line(), "unterminated block"));
            }
            out.push(self.parse_stmt()?);
        }
        self.expect(&Tok::RBrace, "'}'")?;
        Ok(out)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, CompileError> {
        match self.peek().clone() {
            Tok::Semi => {
                self.advance();
                Ok(Stmt::Empty)
            }
            Tok::LBrace => Ok(Stmt::Block(self.parse_block()?)),
            Tok::Var => {
                self.advance();
                let items = self.parse_var_items()?;
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Var(items))
            }
            Tok::Const => {
                self.advance();
                let items = self.parse_var_items()?;
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Var(items))
            }
            Tok::Debugger => {
                self.advance();
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Empty)
            }
            Tok::If => {
                self.advance();
                self.expect(&Tok::LParen, "'('")?;
                let cond = self.parse_expression()?;
                self.expect(&Tok::RParen, "')'")?;
                let then = Box::new(self.parse_stmt()?);
                let else_ = if self.eat(&Tok::Else) {
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    None
                };
                Ok(Stmt::If { cond, then, else_ })
            }
            Tok::While => {
                self.advance();
                self.expect(&Tok::LParen, "'('")?;
                let cond = self.parse_expression()?;
                self.expect(&Tok::RParen, "')'")?;
                let body = Box::new(self.parse_stmt()?);
                Ok(Stmt::While { cond, body })
            }
            Tok::Do => {
                self.advance();
                let body = Box::new(self.parse_stmt()?);
                self.expect(&Tok::While, "'while'")?;
                self.expect(&Tok::LParen, "'('")?;
                let cond = self.parse_expression()?;
                self.expect(&Tok::RParen, "')'")?;
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::DoWhile { body, cond })
            }
            Tok::For => self.parse_for(),
            Tok::Return => {
                self.advance();
                let value = if self.at(&Tok::Semi) || self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                    None
                } else {
                    Some(self.parse_expression()?)
                };
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Return(value))
            }
            Tok::Break => {
                self.advance();
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Break)
            }
            Tok::Continue => {
                self.advance();
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Continue)
            }
            Tok::Throw => {
                self.advance();
                let value = self.parse_expression()?;
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::Throw(value))
            }
            Tok::Try => self.parse_try(),
            Tok::Switch => self.parse_switch(),
            Tok::With => self.parse_with(),
            Tok::Property => self.parse_property_def(),
            Tok::Function if matches!(self.peek_tok(1), Some(Tok::Ident(_))) => {
                self.advance();
                let name = self.expect_ident()?;
                let (params, unnamed_rest) = self.parse_params()?;
                let body = self.parse_block()?;
                Ok(Stmt::FuncDecl {
                    name,
                    params,
                    unnamed_rest,
                    body,
                })
            }
            Tok::Class => self.parse_class(),
            _ => {
                let e = self.parse_expression()?;
                // TJS2 accepts an omitted semicolon before '}' / EOF (the
                // structured-storage expressions end this way).
                if !self.eat(&Tok::Semi) && !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                    self.expect(&Tok::Semi, "';'")?;
                }
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn parse_var_items(&mut self) -> Result<Vec<(String, Option<Expr>)>, CompileError> {
        let mut items = Vec::new();
        loop {
            let name = self.expect_ident()?;
            if self.eat(&Tok::Colon) {
                let _ = self.expect_member_name()?;
            }
            let init = if self.eat(&Tok::Assign) {
                Some(self.parse_assign()?)
            } else {
                None
            };
            items.push((name, init));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(items)
    }

    fn parse_for(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // for
        self.expect(&Tok::LParen, "'('")?;
        let init = if self.at(&Tok::Semi) {
            None
        } else if self.eat(&Tok::Var) || self.eat(&Tok::Const) {
            Some(Box::new(Stmt::Var(self.parse_var_items()?)))
        } else {
            Some(Box::new(Stmt::Expr(self.parse_expression()?)))
        };
        self.expect(&Tok::Semi, "';'")?;
        let cond = if self.at(&Tok::Semi) {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect(&Tok::Semi, "';'")?;
        let step = if self.at(&Tok::RParen) {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect(&Tok::RParen, "')'")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            cond,
            step,
            body,
        })
    }

    fn parse_try(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // try
        let body = Box::new(self.parse_stmt()?);
        let catch = if self.eat(&Tok::Catch) {
            let name = if self.eat(&Tok::LParen) {
                if self.eat(&Tok::RParen) {
                    None
                } else {
                    let n = self.expect_ident()?;
                    self.expect(&Tok::RParen, "')'")?;
                    Some(n)
                }
            } else {
                None
            };
            let cbody = Box::new(self.parse_stmt()?);
            Some((name, cbody))
        } else {
            None
        };
        let finally = if self.eat(&Tok::Finally) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        if catch.is_none() && finally.is_none() {
            return Err(CompileError::new(
                self.line(),
                "try requires catch or finally",
            ));
        }
        Ok(Stmt::Try {
            body,
            catch,
            finally,
        })
    }

    fn parse_switch(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // switch
        self.expect(&Tok::LParen, "'('")?;
        let value = self.parse_expression()?;
        self.expect(&Tok::RParen, "')'")?;
        self.expect(&Tok::LBrace, "'{'")?;
        let mut cases: Vec<SwitchCase> = Vec::new();
        let mut current: Option<SwitchCase> = None;
        while !self.eat(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return Err(CompileError::new(self.line(), "unterminated switch"));
            }
            match self.peek().clone() {
                Tok::Case => {
                    self.advance();
                    let v = self.parse_expression()?;
                    self.expect(&Tok::Colon, "':'")?;
                    if let Some(c) = current.take() {
                        cases.push(c);
                    }
                    current = Some(SwitchCase {
                        value: Some(v),
                        body: Vec::new(),
                    });
                }
                Tok::Default => {
                    self.advance();
                    self.expect(&Tok::Colon, "':'")?;
                    if let Some(c) = current.take() {
                        cases.push(c);
                    }
                    current = Some(SwitchCase {
                        value: None,
                        body: Vec::new(),
                    });
                }
                _ => {
                    let Some(cur) = current.as_mut() else {
                        return Err(CompileError::new(
                            self.line(),
                            "statement outside of 'case' or 'default' in switch",
                        ));
                    };
                    cur.body.push(self.parse_stmt()?);
                }
            }
        }
        if let Some(c) = current.take() {
            cases.push(c);
        }
        Ok(Stmt::Switch { value, cases })
    }

    fn parse_with(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // with
        self.expect(&Tok::LParen, "'('")?;
        let expr = self.parse_expression()?;
        self.expect(&Tok::RParen, "')'")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::With { expr, body })
    }

    fn parse_property_def(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // property
        let name = self.expect_member_name()?;
        self.expect(&Tok::LBrace, "'{'")?;
        let mut getter: Option<MethodBody> = None;
        let mut setter: Option<MethodBody> = None;
        while !self.eat(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return Err(CompileError::new(
                    self.line(),
                    "unterminated property definition",
                ));
            }
            match self.peek().clone() {
                Tok::Semi => {
                    self.advance();
                }
                Tok::Getter => {
                    self.advance();
                    if self.at(&Tok::LParen) {
                        self.advance();
                        self.expect(&Tok::RParen, "')'")?;
                    }
                    let body = self.parse_block()?;
                    getter = Some(MethodBody {
                        params: Vec::new(),
                        body,
                    });
                }
                Tok::Setter => {
                    self.advance();
                    self.expect(&Tok::LParen, "'('")?;
                    let param = self.expect_ident()?;
                    if self.eat(&Tok::Colon) {
                        let _ = self.expect_member_name()?;
                    }
                    self.expect(&Tok::RParen, "')'")?;
                    let body = self.parse_block()?;
                    setter = Some(MethodBody {
                        params: vec![Param {
                            name: param,
                            default: None,
                            collapse: false,
                        }],
                        body,
                    });
                }
                other => {
                    return Err(CompileError::new(
                        self.line(),
                        format!(
                            "expected 'getter' or 'setter' in property definition, found {:?}",
                            other
                        ),
                    ));
                }
            }
        }
        if getter.is_none() && setter.is_none() {
            return Err(CompileError::new(
                self.line(),
                "property requires a getter or a setter",
            ));
        }
        Ok(Stmt::Property {
            name,
            getter,
            setter,
        })
    }

    fn parse_class(&mut self) -> Result<Stmt, CompileError> {
        self.advance(); // class
        let name = self.expect_ident()?;
        let mut bases = Vec::new();
        if self.eat(&Tok::Extends) {
            loop {
                bases.push(self.parse_assign()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(&Tok::LBrace, "'{'")?;
        let mut members = Vec::new();
        while !self.eat(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return Err(CompileError::new(self.line(), "unterminated class body"));
            }
            match self.peek().clone() {
                Tok::Semi => {
                    self.advance();
                }
                Tok::Var | Tok::Const => {
                    self.advance();
                    let items = self.parse_var_items()?;
                    if self.at(&Tok::Semi) {
                        self.advance();
                    }
                    members.push(Stmt::Var(items));
                }
                Tok::Function => {
                    self.advance();
                    let mname = self.expect_ident()?;
                    let (params, unnamed_rest) = self.parse_params()?;
                    let body = self.parse_block()?;
                    members.push(Stmt::FuncDecl {
                        name: mname,
                        params,
                        unnamed_rest,
                        body,
                    });
                }
                Tok::Property => {
                    members.push(self.parse_property_def()?);
                }
                other => {
                    if matches!(other, Tok::RBrace | Tok::Eof) {
                        return Err(CompileError::new(
                            self.line(),
                            format!("unexpected token in class body: {:?}", other),
                        ));
                    }
                    members.push(self.parse_stmt()?);
                }
            }
        }
        Ok(Stmt::ClassDecl { name, bases, members })
    }

    fn parse_params(&mut self) -> Result<(Vec<Param>, bool), CompileError> {
        let mut params = Vec::new();
        if !self.at(&Tok::LParen) {
            // TJS2 allows functions without a parameter list: `function { ... }`.
            return Ok((params, false));
        }
        self.advance(); // '('
        if !self.at(&Tok::RParen) {
            if self.eat(&Tok::Star) {
                self.expect(&Tok::RParen, "')'")?;
                return Ok((params, true));
            }
            loop {
                let name = self.expect_ident()?;
                if self.eat(&Tok::Colon) {
                    let _ = self.expect_member_name()?;
                }
                if self.eat(&Tok::Star) {
                    params.push(Param {
                        name,
                        default: None,
                        collapse: true,
                    });
                    self.expect(&Tok::RParen, "')'")?;
                    return Ok((params, false));
                }
                let default = if self.eat(&Tok::Assign) {
                    Some(self.parse_assign()?)
                } else {
                    None
                };
                params.push(Param {
                    name,
                    default,
                    collapse: false,
                });
                if !self.eat(&Tok::Comma) {
                    break;
                }
                if self.eat(&Tok::Star) {
                    self.expect(&Tok::RParen, "')'")?;
                    return Ok((params, true));
                }
            }
        }
        self.expect(&Tok::RParen, "')'")?;
        Ok((params, false))
    }

    fn parse_args(&mut self) -> Result<Vec<CallArg>, CompileError> {
        self.expect(&Tok::LParen, "'('")?;
        if self.eat(&Tok::Ellipsis) {
            self.expect(&Tok::RParen, "')'")?;
            return Ok(vec![CallArg::Omit]);
        }
        let mut args = Vec::new();
        if !self.at(&Tok::RParen) {
            loop {
                if self.at(&Tok::Star)
                    && matches!(self.peek_tok(1), Some(Tok::Comma) | Some(Tok::RParen))
                {
                    self.advance();
                    args.push(CallArg::ExpandUnnamed);
                } else if self.at(&Tok::Comma) || self.at(&Tok::RParen) {
                    // Omitted argument slot: `f(a, , b)` / `f(a,)`.
                    args.push(CallArg::Expr(Expr::Void));
                } else {
                    let prev = self.allow_expand;
                    self.allow_expand = true;
                    let parsed = self.parse_assign();
                    self.allow_expand = prev;
                    match parsed? {
                        Expr::Expand(inner) => args.push(CallArg::Expand(*inner)),
                        other => args.push(CallArg::Expr(other)),
                    }
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen, "')'")?;
        Ok(args)
    }

    fn parse_expression(&mut self) -> Result<Expr, CompileError> {
        let e = self.parse_comma()?;
        if self.eat(&Tok::If) {
            let cond = self.parse_expression()?;
            return Ok(Expr::If {
                expr: Box::new(e),
                cond: Box::new(cond),
            });
        }
        Ok(e)
    }

    fn parse_comma(&mut self) -> Result<Expr, CompileError> {
        let mut e = self.parse_assign()?;
        while self.eat(&Tok::Comma) {
            let right = self.parse_assign()?;
            e = Expr::Comma(Box::new(e), Box::new(right));
        }
        Ok(e)
    }

    fn parse_assign(&mut self) -> Result<Expr, CompileError> {
        let lhs = self.parse_conditional()?;
        if self.eat(&Tok::Swap) {
            let rhs = self.parse_assign()?;
            return Ok(Expr::Swap {
                left: Box::new(lhs),
                right: Box::new(rhs),
            });
        }
        let op = match self.peek() {
            Tok::Assign => {
                self.advance();
                None
            }
            Tok::PlusEq => {
                self.advance();
                Some(BinOp::Add)
            }
            Tok::MinusEq => {
                self.advance();
                Some(BinOp::Sub)
            }
            Tok::StarEq => {
                self.advance();
                Some(BinOp::Mul)
            }
            Tok::SlashEq => {
                self.advance();
                Some(BinOp::Div)
            }
            Tok::PercentEq => {
                self.advance();
                Some(BinOp::Mod)
            }
            Tok::BackslashEq => {
                self.advance();
                Some(BinOp::Idiv)
            }
            Tok::AndAndEq => {
                self.advance();
                Some(BinOp::LAnd)
            }
            Tok::OrOrEq => {
                self.advance();
                Some(BinOp::LOr)
            }
            Tok::AmpEq => {
                self.advance();
                Some(BinOp::BitAnd)
            }
            Tok::PipeEq => {
                self.advance();
                Some(BinOp::BitOr)
            }
            Tok::CaretEq => {
                self.advance();
                Some(BinOp::BitXor)
            }
            Tok::ShlEq => {
                self.advance();
                Some(BinOp::Shl)
            }
            Tok::ShrEq => {
                self.advance();
                Some(BinOp::Shr)
            }
            Tok::UshrEq => {
                self.advance();
                Some(BinOp::Ushr)
            }
            _ => return Ok(lhs),
        };
        let rhs = self.parse_assign()?;
        Ok(Expr::Assign {
            op,
            target: Box::new(lhs),
            value: Box::new(rhs),
        })
    }

    fn parse_conditional(&mut self) -> Result<Expr, CompileError> {
        let cond = self.parse_binary(0)?;
        if self.eat(&Tok::Question) {
            let then = self.parse_assign()?;
            self.expect(&Tok::Colon, "':'")?;
            let else_ = self.parse_assign()?;
            Ok(Expr::Ternary {
                cond: Box::new(cond),
                then: Box::new(then),
                else_: Box::new(else_),
            })
        } else {
            Ok(cond)
        }
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr, CompileError> {
        let mut left = self.parse_unary()?;
        loop {
            if self.allow_expand
                && min_prec == 0
                && self.at(&Tok::Star)
                && matches!(self.peek_tok(1), Some(Tok::Comma) | Some(Tok::RParen))
            {
                self.advance();
                left = Expr::Expand(Box::new(left));
                continue;
            }
            let (prec, kind) = match binary_info(self.peek()) {
                Some(x) => x,
                None => break,
            };
            if prec < min_prec {
                break;
            }
            self.advance();
            let right = match kind {
                BinKind::InContextOf => self.parse_binary(prec)?,
                _ => self.parse_binary(prec + 1)?,
            };
            left = match kind {
                BinKind::Bin(op) => Expr::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                BinKind::And => Expr::Logical {
                    and: true,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                BinKind::Or => Expr::Logical {
                    and: false,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                BinKind::InContextOf => Expr::InContextOf {
                    callee: Box::new(left),
                    context: Box::new(right),
                },
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, CompileError> {
        // Cast syntax `(int) expr`, `(real) expr`, `(string) expr`, `(octet) expr`.
        if self.at(&Tok::LParen) && matches!(self.peek_tok(2), Some(Tok::RParen)) {
            let cast = match self.peek_tok(1) {
                Some(Tok::IntKw) => Some(UnOp::ToInt),
                Some(Tok::RealKw) => Some(UnOp::ToReal),
                Some(Tok::StringKw) => Some(UnOp::ToString),
                Some(Tok::OctetKw) => Some(UnOp::ToOctet),
                _ => None,
            };
            if let Some(op) = cast {
                self.advance();
                self.advance();
                self.advance();
                let e = self.parse_unary()?;
                return Ok(Expr::Unary {
                    op,
                    expr: Box::new(e),
                });
            }
        }
        match self.peek().clone() {
            Tok::Bang => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::Not,
                    expr: Box::new(e),
                })
            }
            Tok::Tilde => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::BitNot,
                    expr: Box::new(e),
                })
            }
            Tok::Minus => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(e),
                })
            }
            Tok::Plus => {
                // Unary plus: TJS2 numeric coercion (VM_NUM).
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::ToNumber,
                    expr: Box::new(e),
                })
            }
            Tok::Typeof => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::TypeOf,
                    expr: Box::new(e),
                })
            }
            Tok::Sharp => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::CharCode,
                    expr: Box::new(e),
                })
            }
            Tok::Dollar => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::CharFrom,
                    expr: Box::new(e),
                })
            }
            Tok::Invalidate => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Invalidate(Box::new(e)))
            }
            Tok::IsValid => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::IsValid(Box::new(e)))
            }
            Tok::Delete => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Delete(Box::new(e)))
            }
            Tok::Amp => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::IgnoreProp(Box::new(e)))
            }
            Tok::Star => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::PropAccess(Box::new(e)))
            }
            Tok::IntKw => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::ToInt,
                    expr: Box::new(e),
                })
            }
            Tok::RealKw => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::ToReal,
                    expr: Box::new(e),
                })
            }
            Tok::StringKw => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::ToString,
                    expr: Box::new(e),
                })
            }
            Tok::OctetKw => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::ToOctet,
                    expr: Box::new(e),
                })
            }
            Tok::PlusPlus => {
                self.advance();
                let target = self.parse_unary()?;
                Ok(Expr::Update {
                    inc: true,
                    prefix: true,
                    target: Box::new(target),
                })
            }
            Tok::MinusMinus => {
                self.advance();
                let target = self.parse_unary()?;
                Ok(Expr::Update {
                    inc: false,
                    prefix: true,
                    target: Box::new(target),
                })
            }
            Tok::New => {
                self.advance();
                let callee = self.parse_postfix_no_call()?;
                let args = if self.at(&Tok::LParen) {
                    self.parse_args()?
                } else {
                    Vec::new()
                };
                let e = Expr::New {
                    callee: Box::new(callee),
                    args,
                };
                self.parse_postfix_tail(e)
            }
            _ => {
                let e = self.parse_primary()?;
                self.parse_postfix_tail(e)
            }
        }
    }

    fn parse_postfix_no_call(&mut self) -> Result<Expr, CompileError> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::Dot => {
                    self.advance();
                    let name = self.expect_member_name()?;
                    e = Expr::Member {
                        object: Box::new(e),
                        name,
                    };
                }
                Tok::LBracket => {
                    self.advance();
                    let index = self.parse_expression()?;
                    self.expect(&Tok::RBracket, "']'")?;
                    e = Expr::Index {
                        object: Box::new(e),
                        index: Box::new(index),
                    };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_postfix_tail(&mut self, mut e: Expr) -> Result<Expr, CompileError> {
        loop {
            match self.peek() {
                Tok::Dot => {
                    self.advance();
                    let name = self.expect_member_name()?;
                    e = Expr::Member {
                        object: Box::new(e),
                        name,
                    };
                }
                Tok::LBracket => {
                    self.advance();
                    let index = self.parse_expression()?;
                    self.expect(&Tok::RBracket, "']'")?;
                    e = Expr::Index {
                        object: Box::new(e),
                        index: Box::new(index),
                    };
                }
                Tok::LParen => {
                    let args = self.parse_args()?;
                    e = Expr::Call {
                        callee: Box::new(e),
                        args,
                    };
                }
                Tok::IsValid => {
                    self.advance();
                    e = Expr::IsValid(Box::new(e));
                }
                Tok::Bang => {
                    self.advance();
                    e = Expr::Eval(Box::new(e));
                }
                Tok::PlusPlus => {
                    self.advance();
                    e = Expr::Update {
                        inc: true,
                        prefix: false,
                        target: Box::new(e),
                    };
                }
                Tok::MinusMinus => {
                    self.advance();
                    e = Expr::Update {
                        inc: false,
                        prefix: false,
                        target: Box::new(e),
                    };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, CompileError> {
        let line = self.line();
        match self.peek().clone() {
            Tok::Int(v) => {
                self.advance();
                Ok(Expr::Int(v))
            }
            Tok::Real(v) => {
                self.advance();
                Ok(Expr::Real(v))
            }
            Tok::Str(mut s) => {
                self.advance();
                // TJS2 concatenates adjacent string literals implicitly.
                while let Tok::Str(more) = self.peek().clone() {
                    self.advance();
                    s.push_str(&more);
                }
                Ok(Expr::Str(s))
            }
            Tok::OctetLit(bytes) => {
                self.advance();
                Ok(Expr::Octet(bytes))
            }
            Tok::Regex(pattern, flags) => {
                self.advance();
                Ok(Expr::Regex(pattern, flags))
            }
            Tok::True => {
                self.advance();
                Ok(Expr::Int(1))
            }
            Tok::False => {
                self.advance();
                Ok(Expr::Int(0))
            }
            Tok::Void => {
                self.advance();
                Ok(Expr::Void)
            }
            Tok::Null => {
                self.advance();
                Ok(Expr::Null)
            }
            Tok::This => {
                self.advance();
                Ok(Expr::This)
            }
            Tok::Super => {
                self.advance();
                Ok(Expr::Super)
            }
            Tok::Dot => {
                self.advance();
                let name = self.expect_member_name()?;
                Ok(Expr::WithMember(name))
            }
            Tok::Ident(s) => {
                self.advance();
                Ok(Expr::Ident(s))
            }
            Tok::LParen => {
                let const_literal = matches!(self.peek_tok(1), Some(Tok::Const))
                    && matches!(self.peek_tok(2), Some(Tok::RParen))
                    && (matches!(
                        self.peek_tok(3),
                        Some(Tok::LBracket) | Some(Tok::PercentLBracket)
                    ) || (matches!(self.peek_tok(3), Some(Tok::Percent))
                        && matches!(self.peek_tok(4), Some(Tok::LBracket))));
                if const_literal {
                    // `(const) [ ... ]` / `(const) %[ ... ]`: constant literal.
                    self.advance();
                    self.advance();
                    self.advance();
                    return self.parse_primary();
                }
                self.advance();
                let e = self.parse_expression()?;
                self.expect(&Tok::RParen, "')'")?;
                Ok(e)
            }
            Tok::LBracket => {
                self.advance();
                let mut items = Vec::new();
                if !self.at(&Tok::RBracket) {
                    loop {
                        if self.at(&Tok::RBracket) {
                            break;
                        }
                        if self.at(&Tok::Comma) {
                            // Empty array element: `[1, , 3]`.
                            self.advance();
                            items.push(Expr::Void);
                            continue;
                        }
                        items.push(self.parse_assign()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RBracket, "']'")?;
                Ok(Expr::Array(items))
            }
            Tok::PercentLBracket => {
                self.advance();
                self.parse_dict_literal_entries()
            }
            // Reference TJS2 lexes `%` and `[` as separate tokens and the
            // parser accepts whitespace between them (`% [ ... ]`).
            Tok::Percent if matches!(self.peek_tok(1), Some(Tok::LBracket)) => {
                self.advance();
                self.advance();
                self.parse_dict_literal_entries()
            }
            Tok::Function => {
                self.advance();
                let name = if matches!(self.peek(), Tok::Ident(_)) {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                let (params, unnamed_rest) = self.parse_params()?;
                let body = self.parse_block()?;
                Ok(Expr::FuncExpr {
                    name,
                    params,
                    unnamed_rest,
                    body,
                })
            }
            other => Err(CompileError::new(
                line,
                format!("unexpected token in expression: {:?}", other),
            )),
        }
    }

    /// Parse the body of a dictionary literal after `%[` / `% [` has been
    /// consumed (through the closing `]`).
    fn parse_dict_literal_entries(&mut self) -> Result<Expr, CompileError> {
        let mut entries: Vec<(Expr, Expr)> = Vec::new();
        if !self.at(&Tok::RBracket) {
            if self.at(&Tok::Comma) && matches!(self.peek_tok(1), Some(Tok::RBracket)) {
                self.advance(); // trailing dummy comma
            } else {
                loop {
                    if self.at(&Tok::RBracket) {
                        break;
                    }
                    let literal_key = match (self.peek().clone(), self.peek_tok(1)) {
                        (Tok::Str(s), Some(Tok::Colon)) => Some(Expr::Str(s)),
                        (Tok::Ident(s), Some(Tok::Colon)) => Some(Expr::Str(s)),
                        (Tok::Int(i), Some(Tok::Colon)) => Some(Expr::Str(i.to_string())),
                        (other, Some(Tok::Colon)) => {
                            keyword_word(&other).map(|w| Expr::Str(w.to_string()))
                        }
                        _ => None,
                    };
                    let key = if let Some(k) = literal_key {
                        self.advance(); // key
                        self.advance(); // ':'
                        k
                    } else {
                        let k = self.parse_assign()?;
                        if !self.eat(&Tok::Comma) {
                            return Err(CompileError::new(
                                self.line(),
                                "expected ':' or '=>' after object literal key",
                            ));
                        }
                        k
                    };
                    let value = self.parse_assign()?;
                    entries.push((key, value));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
            }
        }
        self.expect(&Tok::RBracket, "']'")?;
        Ok(Expr::Object(entries))
    }
}

enum BinKind {
    Bin(BinOp),
    And,
    Or,
    InContextOf,
}

fn binary_info(t: &Tok) -> Option<(u8, BinKind)> {
    Some(match t {
        Tok::InContextOf => (11, BinKind::InContextOf),
        Tok::OrOr => (1, BinKind::Or),
        Tok::AndAnd => (2, BinKind::And),
        Tok::Pipe => (3, BinKind::Bin(BinOp::BitOr)),
        Tok::Caret => (4, BinKind::Bin(BinOp::BitXor)),
        Tok::Amp => (5, BinKind::Bin(BinOp::BitAnd)),
        Tok::Eq => (6, BinKind::Bin(BinOp::Eq)),
        Tok::Neq => (6, BinKind::Bin(BinOp::Neq)),
        Tok::StrictEq => (6, BinKind::Bin(BinOp::StrictEq)),
        Tok::StrictNeq => (6, BinKind::Bin(BinOp::StrictNeq)),
        Tok::Lt => (7, BinKind::Bin(BinOp::Lt)),
        Tok::Le => (7, BinKind::Bin(BinOp::Le)),
        Tok::Gt => (7, BinKind::Bin(BinOp::Gt)),
        Tok::Ge => (7, BinKind::Bin(BinOp::Ge)),
        Tok::Instanceof => (7, BinKind::Bin(BinOp::InstanceOf)),
        Tok::Shl => (8, BinKind::Bin(BinOp::Shl)),
        Tok::Shr => (8, BinKind::Bin(BinOp::Shr)),
        Tok::Ushr => (8, BinKind::Bin(BinOp::Ushr)),
        Tok::Plus => (9, BinKind::Bin(BinOp::Add)),
        Tok::Minus => (9, BinKind::Bin(BinOp::Sub)),
        Tok::Star => (10, BinKind::Bin(BinOp::Mul)),
        Tok::Slash => (10, BinKind::Bin(BinOp::Div)),
        Tok::Percent => (10, BinKind::Bin(BinOp::Mod)),
        Tok::Backslash => (10, BinKind::Bin(BinOp::Idiv)),
        _ => return None,
    })
}

fn keyword_word(t: &Tok) -> Option<&'static str> {
    Some(match t {
        Tok::Var => "var",
        Tok::Function => "function",
        Tok::Class => "class",
        Tok::If => "if",
        Tok::Else => "else",
        Tok::While => "while",
        Tok::Do => "do",
        Tok::For => "for",
        Tok::Return => "return",
        Tok::Break => "break",
        Tok::Continue => "continue",
        Tok::Try => "try",
        Tok::Catch => "catch",
        Tok::Finally => "finally",
        Tok::Throw => "throw",
        Tok::New => "new",
        Tok::This => "this",
        Tok::Void => "void",
        Tok::Null => "null",
        Tok::True => "true",
        Tok::False => "false",
        Tok::Typeof => "typeof",
        Tok::Extends => "extends",
        Tok::Super => "super",
        Tok::Instanceof => "instanceof",
        Tok::Delete => "delete",
        Tok::Invalidate => "invalidate",
        Tok::IsValid => "isvalid",
        Tok::InContextOf => "incontextof",
        Tok::With => "with",
        Tok::Switch => "switch",
        Tok::Case => "case",
        Tok::Default => "default",
        Tok::Property => "property",
        Tok::Getter => "getter",
        Tok::Setter => "setter",
        Tok::IntKw => "int",
        Tok::RealKw => "real",
        Tok::StringKw => "string",
        Tok::OctetKw => "octet",
        Tok::Const => "const",
        Tok::Debugger => "debugger",
        _ => return None,
    })
}
