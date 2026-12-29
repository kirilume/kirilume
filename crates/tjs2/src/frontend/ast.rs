//! Abstract syntax tree for the supported TJS2 subset.

use crate::bytecode::{BinOp, UnOp};

#[derive(Clone, Debug)]
pub enum Stmt {
    Empty,
    /// `var a = 1, b;`
    Var(Vec<(String, Option<Expr>)>),
    Expr(Expr),
    Block(Vec<Stmt>),
    If {
        cond: Expr,
        then: Box<Stmt>,
        else_: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
    },
    Break,
    Continue,
    Return(Option<Expr>),
    Throw(Expr),
    Try {
        body: Box<Stmt>,
        catch: Option<(Option<String>, Box<Stmt>)>,
        finally: Option<Box<Stmt>>,
    },
    FuncDecl {
        name: String,
        params: Vec<Param>,
        /// `function f(a, *)` — unnamed rest args are available to `f(*)`.
        unnamed_rest: bool,
        body: Vec<Stmt>,
    },
    ClassDecl {
        name: String,
        /// `extends` base expressions (multiple allowed, first is `super`).
        bases: Vec<Expr>,
        members: Vec<Stmt>,
    },
    Switch {
        value: Expr,
        cases: Vec<SwitchCase>,
    },
    With {
        expr: Expr,
        body: Box<Stmt>,
    },
    /// `property name { getter {...} setter(x) {...} }`.
    Property {
        name: String,
        getter: Option<MethodBody>,
        setter: Option<MethodBody>,
    },
}

#[derive(Clone, Debug)]
pub struct SwitchCase {
    /// `None` for `default:`.
    pub value: Option<Expr>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct MethodBody {
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Int(i64),
    Real(f64),
    Str(String),
    /// `<% xx xx ... %>` octet literal.
    Octet(Vec<u8>),
    /// `/pattern/flags` regular expression literal.
    Regex(String, String),
    Void,
    Null,
    This,
    /// `super` — resolves to the current method's defining class base.
    Super,
    Ident(String),
    /// `.name` — member access on the innermost `with` object.
    WithMember(String),
    Array(Vec<Expr>),
    Object(Vec<(Expr, Expr)>),
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Short-circuit `&&` / `||`.
    Logical {
        and: bool,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then: Box<Expr>,
        else_: Box<Expr>,
    },
    Assign {
        op: Option<BinOp>,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    /// Comma operator: evaluate left (discarding its value), then right.
    Comma(Box<Expr>, Box<Expr>),
    /// `expr if cond` — evaluate `expr` only when `cond` is truthy.
    If {
        expr: Box<Expr>,
        cond: Box<Expr>,
    },
    /// `invalidate expr` — finalize an object and mark it invalid.
    Invalidate(Box<Expr>),
    /// `expr isvalid` / `isvalid expr` — check object validity.
    IsValid(Box<Expr>),
    /// `expr!` — evaluate the string value of `expr` as a TJS2 expression /
    /// script in the current `this` context (TJS2 `T_EVAL` operator).
    Eval(Box<Expr>),
    /// `delete target` — delete a property or local binding.
    Delete(Box<Expr>),
    /// `&expr` — ignore property-access hooks (raw member access).
    IgnoreProp(Box<Expr>),
    /// `*expr` — force property-access hooks.
    PropAccess(Box<Expr>),
    /// Parse-time marker for `expr *` in call arguments.
    Expand(Box<Expr>),
    /// `callee incontextof context` — bind a function's `this` to `context`.
    InContextOf {
        callee: Box<Expr>,
        context: Box<Expr>,
    },
    /// `left <-> right` — swap the values of two lvalues.
    Swap {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Update {
        inc: bool,
        prefix: bool,
        target: Box<Expr>,
    },
    Member {
        object: Box<Expr>,
        name: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    New {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    FuncExpr {
        name: Option<String>,
        params: Vec<Param>,
        unnamed_rest: bool,
        body: Vec<Stmt>,
    },
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub default: Option<Expr>,
    /// `param *` — receives remaining arguments as an array.
    pub collapse: bool,
}

#[derive(Clone, Debug)]
pub enum CallArg {
    Expr(Expr),
    /// `...` — forward all arguments received by the current function.
    Omit,
    /// `expr *` — expand an array's elements as arguments.
    Expand(Expr),
    /// `*` — expand the current function's unnamed rest arguments.
    ExpandUnnamed,
}
