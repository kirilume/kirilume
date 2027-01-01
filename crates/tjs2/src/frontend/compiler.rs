//! AST → bytecode compiler (TJS2 semantics).
//!
//! Variable resolution follows the original TJS2 compiler
//! (`tjsInterCodeGen.cpp`):
//! * a name bound in the current function's local namespace (parameters,
//!   `var` declarations, function/class declarations, catch variables) compiles
//!   to a frame slot (`Local(slot)`);
//! * any other name compiles to a property access on `this`
//!   (`this.<name>`), because TJS2's compiler rewrites unresolved identifiers
//!   into a `this` member access. At top level `this` is the global object, so
//!   top-level `var` declarations become global members.
//!
//! There is no lexical capture of outer function locals: functions only close
//! over `this` (matching `tTJSVariantClosure { Object, ObjThis }`).
//!
//! Local slots are allocated statically per function: parameters first
//! (`0..params.len()`), then collected `var`/function/class/catch bindings, then
//! compiler temporaries. The VM allocates `Frame.locals` with `local_count`
//! slots per call.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::{CallArg, Expr, Param, Stmt, SwitchCase};
use crate::bytecode::{
    Argc, BinOp, CallArgKind, ClassTemplate, FunctionProto, Op, Program, PropertyTemplate,
    TryHandler, UnOp,
};
use crate::lexer;
use crate::parser::Parser;
use crate::preprocess::PpVars;
use crate::CompileError;

/// Lex, parse and compile `src` into a runnable [`Program`].
pub fn compile(src: &str) -> Result<Program, CompileError> {
    compile_with_mode(src, false, false, &mut PpVars::default())
}

/// Like [`compile`], using the script engine's persistent PP variables
/// (`tTJS::PPValues`).
pub fn compile_pp(src: &str, pp: &mut PpVars) -> Result<Program, CompileError> {
    compile_with_mode(src, false, false, pp)
}

/// Compile in TJS2 expression mode (`TVPExecuteExpression` / `Scripts.eval`).
///
/// The original lexer appends `;` to the source and, when a result is
/// requested, emits a `return` token before the first token so the value of
/// the expression becomes the script's completion value.
pub fn compile_expression(src: &str, result_needed: bool) -> Result<Program, CompileError> {
    compile_expression_pp(src, result_needed, &mut PpVars::default())
}

/// Like [`compile_expression`], using the script engine's persistent PP
/// variables.
pub fn compile_expression_pp(
    src: &str,
    result_needed: bool,
    pp: &mut PpVars,
) -> Result<Program, CompileError> {
    compile_with_mode(src, true, result_needed, pp)
}

fn compile_with_mode(
    src: &str,
    expr_mode: bool,
    result_needed: bool,
    pp: &mut PpVars,
) -> Result<Program, CompileError> {
    // The reference TJS2 compiler reads a NUL-terminated wide string, so an
    // embedded U+0000 ends the source text. Some repacked games append
    // UTF-16 data after the narrow script text; reference hosts stop at the
    // first NUL instead of failing with "unexpected character '\u0000'".
    let src = match src.find('\0') {
        Some(i) => &src[..i],
        None => src,
    };
    let owned;
    let src = if expr_mode {
        owned = format!("{};", src);
        owned.as_str()
    } else {
        src
    };
    let preprocessed = crate::preprocess::preprocess_with_pp(src, pp)?;
    let mut toks = lexer::tokenize(&preprocessed)?;
    if expr_mode && result_needed {
        toks.insert(0, lexer::Token { tok: lexer::Tok::Return, line: 1 });
    }
    let mut parser = Parser::new(toks);
    let stmts = parser.parse_program()?;
    let mut c = Compiler {
        functions: Vec::new(),
        classes: Vec::new(),
    };
    // The top-level context is like TJS2's ctTopLevel: `var` becomes a member
    // of `this` (the global object), but catch bindings are still local slots.
    let entry = c.compile_function("<main>", Vec::new(), false, &stmts, true)?;
    let Compiler { functions: raw_functions, classes } = c;
    let mut functions = Vec::with_capacity(raw_functions.len());
    for raw in &raw_functions {
        let lowered = crate::frontend::lower::lower_function(&crate::frontend::lower::LowerInput {
            local_count: raw.local_count,
            collapse_param: raw.collapse_param,
            unnamed_rest_base: raw.unnamed_rest_base,
            code: &raw.code,
            handlers: &raw.handlers,
            out_calls: &raw.out_calls,
            classes: &classes,
        })?;
        functions.push(Rc::new(FunctionProto {
            name: raw.name.clone(),
            params: raw.params.clone(),
            collapse_param: raw.collapse_param,
            unnamed_rest_base: raw.unnamed_rest_base,
            local_count: raw.local_count,
            reg: lowered.reg,
            handlers: lowered.handlers,
            out_calls: lowered.out_calls,
            nested_decls: raw.nested_decls.clone(),
            nested_props: raw.nested_props.clone(),
        }));
    }
    Ok(Program {
        functions,
        classes,
        entry,
    })
}

struct LoopCtx {
    break_patches: Vec<usize>,
    continue_patches: Vec<usize>,
    /// `false` for `switch` contexts (which accept `break` but not `continue`).
    is_loop: bool,
    /// Number of active `finally` contexts when this loop/switch was entered;
    /// `break`/`continue` run only the `finally` blocks entered after this.
    finally_depth: usize,
}

#[derive(Clone)]
struct FinallyCtx {
    block: Stmt,
    /// `loops` stack depth at the `try` statement site.
    loop_depth: usize,
    /// `try_depth` (active handler count) outside this `try`.
    try_depth: usize,
    /// `with_slots` depth at the `try` statement site.
    with_depth: usize,
}

/// One TJS2 compile-time namespace level (reference `tTJSLocalNamespace`
/// level pushed by blocks, `for`, `switch` and `catch`).
struct ScopeFrame {
    /// Whether `var` in this scope creates local frame slots (reference
    /// `Namespace.GetLevel() >= base`); false at top-level script root and
    /// class-body level where declarations become members on `this`.
    local: bool,
    /// Names declared in this scope (duplicate `var` reuses the slot).
    declared: HashMap<String, u32>,
    /// Bindings shadowed/created by this scope, restored on exit.
    saved: Vec<(String, Option<u32>)>,
}

struct FnCtx {
    code: Vec<Op>,
    handlers: Vec<TryHandler>,
    loops: Vec<LoopCtx>,
    /// Visible local bindings by name (innermost scope wins).
    locals: HashMap<String, u32>,
    /// Compile-time block scope stack.
    scopes: Vec<ScopeFrame>,
    next_slot: u32,
    /// Whether `...` argument forwarding is valid here (functions only, not
    /// top-level script code).
    allow_omit: bool,
    /// Temp slots holding the innermost `with` object(s), for `.member`.
    with_slots: Vec<u32>,
    /// Active `try`/`finally` blocks, innermost last.
    finally_stack: Vec<FinallyCtx>,
    /// Number of try handlers currently active along the emitted path.
    try_depth: usize,
    /// Call-pc → (argument index, local slot) writeback map for native
    /// methods that assign through their `param` out-arguments.
    out_calls: HashMap<u32, Vec<(u32, u32)>>,
    /// Whether this is the top-level script body (nested function
    /// declarations attach to `this`, not to a function object).
    is_top: bool,
    /// Named nested function declarations compiled inside this function.
    nested_decls: Vec<(String, u32)>,
    /// Property declarations compiled inside this function (installed on the
    /// function object at closure creation).
    nested_props: Vec<PropertyTemplate>,
}

impl FnCtx {
    fn new(allow_omit: bool, is_top: bool) -> Self {
        FnCtx {
            code: Vec::new(),
            handlers: Vec::new(),
            loops: Vec::new(),
            locals: HashMap::new(),
            scopes: Vec::new(),
            next_slot: 0,
            allow_omit,
            with_slots: Vec::new(),
            finally_stack: Vec::new(),
            try_depth: 0,
            out_calls: HashMap::new(),
            is_top,
            nested_decls: Vec::new(),
            nested_props: Vec::new(),
        }
    }

    fn emit(&mut self, op: Op) -> usize {
        self.code.push(op);
        self.code.len() - 1
    }

    fn slot(&self, name: &str) -> Option<u32> {
        self.locals.get(name).copied()
    }

    fn current_scope_local(&self) -> bool {
        self.scopes.last().map(|s| s.local).unwrap_or(false)
    }

    fn enter_scope(&mut self, local: bool) {
        self.scopes.push(ScopeFrame {
            local,
            declared: HashMap::new(),
            saved: Vec::new(),
        });
    }

    fn exit_scope(&mut self) {
        if let Some(frame) = self.scopes.pop() {
            for (name, prev) in frame.saved.into_iter().rev() {
                match prev {
                    Some(slot) => {
                        self.locals.insert(name, slot);
                    }
                    None => {
                        self.locals.remove(&name);
                    }
                }
            }
        }
    }

    /// Declare `name` in the innermost scope. Returns `None` when the scope
    /// is not a local scope (declaration becomes a member on `this`).
    fn declare_var(&mut self, name: &str) -> Option<u32> {
        let frame = self.scopes.last_mut()?;
        if !frame.local {
            return None;
        }
        if let Some(&slot) = frame.declared.get(name) {
            return Some(slot);
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        let prev = self.locals.insert(name.to_string(), slot);
        frame.declared.insert(name.to_string(), slot);
        frame.saved.push((name.to_string(), prev));
        Some(slot)
    }

    /// Remove the innermost visible binding of `name` (compile-time `delete`).
    fn delete_local(&mut self, name: &str) -> bool {
        for i in (0..self.scopes.len()).rev() {
            if self.scopes[i].declared.remove(name).is_some() {
                let pos = self.scopes[i]
                    .saved
                    .iter()
                    .rposition(|(n, _)| n == name);
                if let Some(pos) = pos {
                    let (_, prev) = self.scopes[i].saved.remove(pos);
                    match prev {
                        Some(slot) => {
                            self.locals.insert(name.to_string(), slot);
                        }
                        None => {
                            self.locals.remove(name);
                        }
                    }
                } else {
                    self.locals.remove(name);
                }
                return true;
            }
        }
        false
    }

    /// Allocate an anonymous compiler temporary slot.
    fn temp(&mut self) -> u32 {
        let slot = self.next_slot;
        self.next_slot += 1;
        slot
    }

    fn jump_placeholder(&mut self) -> usize {
        self.emit(Op::Jump(0))
    }

    fn patch_jump(&mut self, index: usize, target: u32) {
        match self.code.get_mut(index) {
            Some(Op::Jump(p)) | Some(Op::JumpIfFalse(p)) | Some(Op::JumpIfTrue(p)) => {
                *p = target;
            }
            _ => unreachable!("patch_jump called on non-jump instruction"),
        }
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }
}

/// Record local-variable arguments of a simple (non-expanded) call so native
/// out-parameter writes can be copied back to the caller's local slots, like
/// the reference compiler passing local registers directly as `param[i]`.
fn record_call_out_args(ctx: &mut FnCtx, pc: usize, args: &[CallArg], argc: &Argc) {
    let Argc::Count(n) = argc else {
        return;
    };
    if *n as usize != args.len() {
        return;
    }
    let mut list: Vec<(u32, u32)> = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if let CallArg::Expr(Expr::Ident(name)) = a {
            if let Some(slot) = ctx.slot(name) {
                list.push((i as u32, slot));
            }
        }
    }
    if !list.is_empty() {
        ctx.out_calls.insert(pc as u32, list);
    }
}

/// Collect class declarations that belong to the top-level context, no matter
/// how deeply nested in blocks, stopping at function and class bodies (which
/// have their own scopes). Reference TJS2 hoists all of these into the script
/// prologue.
fn collect_top_class_decls<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Stmt>) {
    for stmt in stmts {
        match stmt {
            Stmt::ClassDecl { .. } => out.push(stmt),
            Stmt::Block(body) => collect_top_class_decls(body, out),
            Stmt::If { then, else_, .. } => {
                collect_top_class_decls(std::slice::from_ref(then), out);
                if let Some(e) = else_ {
                    collect_top_class_decls(std::slice::from_ref(e), out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                collect_top_class_decls(std::slice::from_ref(body), out);
            }
            Stmt::For { init, body, .. } => {
                if let Some(init) = init {
                    collect_top_class_decls(std::slice::from_ref(init), out);
                }
                collect_top_class_decls(std::slice::from_ref(body), out);
            }
            Stmt::Try {
                body,
                catch,
                finally,
            } => {
                collect_top_class_decls(std::slice::from_ref(body), out);
                if let Some((_, catch_body)) = catch {
                    collect_top_class_decls(std::slice::from_ref(catch_body), out);
                }
                if let Some(finally_body) = finally {
                    collect_top_class_decls(std::slice::from_ref(finally_body), out);
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_top_class_decls(&c.body, out);
                }
            }
            Stmt::With { body, .. } => {
                collect_top_class_decls(std::slice::from_ref(body), out);
            }
            _ => {}
        }
    }
}

/// Collect property declarations that belong to the top-level context, no
/// matter how deeply nested in blocks, stopping at function and class bodies.
/// Reference TJS2 attaches `property` getter/setter contexts to the enclosing
/// context object when it is created, so top-level properties are visible to
/// the whole script body (even before their textual position).
fn collect_top_property_decls<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Stmt>) {
    for stmt in stmts {
        match stmt {
            Stmt::Property { .. } => out.push(stmt),
            Stmt::Block(body) => collect_top_property_decls(body, out),
            Stmt::If { then, else_, .. } => {
                collect_top_property_decls(std::slice::from_ref(then), out);
                if let Some(e) = else_ {
                    collect_top_property_decls(std::slice::from_ref(e), out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                collect_top_property_decls(std::slice::from_ref(body), out);
            }
            Stmt::For { init, body, .. } => {
                if let Some(init) = init {
                    collect_top_property_decls(std::slice::from_ref(init), out);
                }
                collect_top_property_decls(std::slice::from_ref(body), out);
            }
            Stmt::Try {
                body,
                catch,
                finally,
            } => {
                collect_top_property_decls(std::slice::from_ref(body), out);
                if let Some((_, catch_body)) = catch {
                    collect_top_property_decls(std::slice::from_ref(catch_body), out);
                }
                if let Some(finally_body) = finally {
                    collect_top_property_decls(std::slice::from_ref(finally_body), out);
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_top_property_decls(&c.body, out);
                }
            }
            Stmt::With { body, .. } => {
                collect_top_property_decls(std::slice::from_ref(body), out);
            }
            _ => {}
        }
    }
}

/// Collect every function declaration in a top-level script, descending into
/// blocks and control-flow statements but not into nested function bodies or
/// class bodies (reference `tTJSInterCodeContext::Commit` pushes any function
/// context whose parent is `ctTopLevel` into `NonLocalFunctionDeclVector`).
fn collect_top_func_decls<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Stmt>) {
    for s in stmts {
        match s {
            Stmt::FuncDecl { .. } => out.push(s),
            Stmt::Block(body) => collect_top_func_decls(body, out),
            Stmt::If { then, else_, .. } => {
                collect_top_func_decls(std::slice::from_ref(then), out);
                if let Some(e) = else_ {
                    collect_top_func_decls(std::slice::from_ref(e), out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                collect_top_func_decls(std::slice::from_ref(body), out);
            }
            Stmt::For { init, body, .. } => {
                if let Some(init) = init {
                    collect_top_func_decls(std::slice::from_ref(init), out);
                }
                collect_top_func_decls(std::slice::from_ref(body), out);
            }
            Stmt::Try {
                body,
                catch,
                finally,
            } => {
                collect_top_func_decls(std::slice::from_ref(body), out);
                if let Some((_, catch_body)) = catch {
                    collect_top_func_decls(std::slice::from_ref(catch_body), out);
                }
                if let Some(finally_body) = finally {
                    collect_top_func_decls(std::slice::from_ref(finally_body), out);
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_top_func_decls(&c.body, out);
                }
            }
            Stmt::With { body, .. } => {
                collect_top_func_decls(std::slice::from_ref(body), out);
            }
            _ => {}
        }
    }
}

/// Extract function declarations nested inside class-body statements (for
/// example `if (flag) { function f() {} }`). Reference TJS2 registers these
/// as class members at compile time regardless of the surrounding control
/// flow, so they must not be emitted as runtime local functions.
fn strip_class_nested_funcs(stmt: &Stmt, out: &mut Vec<Stmt>) -> Stmt {
    match stmt {
        Stmt::FuncDecl { .. } => {
            out.push(stmt.clone());
            Stmt::Empty
        }
        Stmt::Block(body) => Stmt::Block(
            body.iter()
                .map(|s| strip_class_nested_funcs(s, out))
                .collect(),
        ),
        Stmt::If { cond, then, else_ } => Stmt::If {
            cond: cond.clone(),
            then: Box::new(strip_class_nested_funcs(then, out)),
            else_: else_
                .as_ref()
                .map(|e| Box::new(strip_class_nested_funcs(e, out))),
        },
        Stmt::While { cond, body } => Stmt::While {
            cond: cond.clone(),
            body: Box::new(strip_class_nested_funcs(body, out)),
        },
        Stmt::DoWhile { body, cond } => Stmt::DoWhile {
            body: Box::new(strip_class_nested_funcs(body, out)),
            cond: cond.clone(),
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => Stmt::For {
            init: init
                .as_ref()
                .map(|i| Box::new(strip_class_nested_funcs(i, out))),
            cond: cond.clone(),
            step: step.clone(),
            body: Box::new(strip_class_nested_funcs(body, out)),
        },
        Stmt::Try {
            body,
            catch,
            finally,
        } => Stmt::Try {
            body: Box::new(strip_class_nested_funcs(body, out)),
            catch: catch.as_ref().map(|(name, body)| {
                (
                    name.clone(),
                    Box::new(strip_class_nested_funcs(body, out)),
                )
            }),
            finally: finally
                .as_ref()
                .map(|f| Box::new(strip_class_nested_funcs(f, out))),
        },
        Stmt::Switch { value, cases } => Stmt::Switch {
            value: value.clone(),
            cases: cases
                .iter()
                .map(|c| SwitchCase {
                    value: c.value.clone(),
                    body: c
                        .body
                        .iter()
                        .map(|s| strip_class_nested_funcs(s, out))
                        .collect(),
                })
                .collect(),
        },
        Stmt::With { expr, body } => Stmt::With {
            expr: expr.clone(),
            body: Box::new(strip_class_nested_funcs(body, out)),
        },
        other => other.clone(),
    }
}

struct RawFunction {
    name: String,
    params: Vec<String>,
    collapse_param: Option<u32>,
    unnamed_rest_base: u32,
    local_count: u32,
    code: Vec<Op>,
    handlers: Vec<TryHandler>,
    out_calls: HashMap<u32, Vec<(u32, u32)>>,
    nested_decls: Vec<(String, u32)>,
    nested_props: Vec<PropertyTemplate>,
}

struct Compiler {
    functions: Vec<RawFunction>,
    classes: Vec<ClassTemplate>,
}

impl Compiler {
    fn compile_function(
        &mut self,
        name: &str,
        params: Vec<Param>,
        unnamed_rest: bool,
        body: &[Stmt],
        is_top: bool,
    ) -> Result<u32, CompileError> {
        self.compile_function_with(name, params, unnamed_rest, body, is_top, !is_top)
    }

    fn compile_function_with(
        &mut self,
        name: &str,
        params: Vec<Param>,
        unnamed_rest: bool,
        body: &[Stmt],
        is_top: bool,
        allow_omit: bool,
    ) -> Result<u32, CompileError> {
        let mut ctx = FnCtx::new(allow_omit, is_top);

        if is_top {
            // Top-level script root: declarations become members on `this`;
            // nested blocks/loops push local scopes (reference ParseDefList
            // starts at namespace level 0).
            ctx.enter_scope(false);
        } else {
            // Reference ParseFunctionDef: an argument-level block scope, then
            // the body block scope.
            ctx.enter_scope(true);
            for p in &params {
                ctx.declare_var(&p.name);
            }
            // Duplicate param names: keep slot numbering aligned with `params`
            // (the VM binds argument `i` to `locals[i]`).
            if (params.len() as u32) > ctx.next_slot {
                ctx.next_slot = params.len() as u32;
            }
            self.emit_param_defaults(&mut ctx, &params)?;
            ctx.enter_scope(true);
        }
        if is_top {
            // Reference tTJSInterCodeContext::Commit: every function context
            // whose parent is ctTopLevel — even inside blocks/if/loops — is
            // pushed to NonLocalFunctionDeclVector and registered on `this`
            // in the script prologue, regardless of runtime control flow.
            self.emit_top_property_hoists(&mut ctx, body)?;
            let mut decls: Vec<&Stmt> = Vec::new();
            collect_top_func_decls(body, &mut decls);
            self.emit_hoisted(&mut ctx, decls.into_iter())?;
            self.emit_top_class_hoists(&mut ctx, body)?;
        } else {
            self.emit_hoisted(&mut ctx, body)?;
        }
        for stmt in body {
            if !matches!(stmt, Stmt::FuncDecl { .. }) {
                self.emit_stmt(&mut ctx, stmt)?;
            }
        }
        ctx.emit(Op::ConstVoid);
        ctx.emit(Op::Return);

        let param_names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        let collapse_param = params
            .iter()
            .position(|p| p.collapse)
            .map(|i| i as u32);
        let unnamed_rest_base = if unnamed_rest {
            params.len() as u32
        } else {
            0
        };
        let idx = self.functions.len() as u32;
        self.functions.push(RawFunction {
            name: name.to_string(),
            params: param_names,
            collapse_param,
            unnamed_rest_base,
            local_count: ctx.next_slot,
            code: ctx.code,
            handlers: ctx.handlers,
            out_calls: ctx.out_calls,
            nested_decls: ctx.nested_decls,
            nested_props: ctx.nested_props,
        });
        Ok(idx)
    }

    fn emit_param_defaults(
        &mut self,
        ctx: &mut FnCtx,
        params: &[Param],
    ) -> Result<(), CompileError> {
        for (i, p) in params.iter().enumerate() {
            let Some(default) = &p.default else {
                continue;
            };
            let slot = i as u32;
            ctx.emit(Op::LoadLocal(slot));
            ctx.emit(Op::ConstVoid);
            ctx.emit(Op::Binary(BinOp::StrictEq));
            let skip = ctx.emit(Op::JumpIfFalse(0));
            self.emit_expr(ctx, default)?;
            ctx.emit(Op::StoreLocal(slot));
            ctx.emit(Op::Pop);
            let end = ctx.here();
            ctx.patch_jump(skip, end);
        }
        Ok(())
    }

    /// Declare `name` (class / function declaration): like the original
    /// compiler's `TJS_MEMBERENSURE | TJS_IGNOREPROP` registration, class and
    /// function declarations replace a same-named property accessor instead of
    /// invoking its (possibly missing) setter. Unresolved names are stored on
    /// `this` (the global object at top level).
    fn emit_store_decl(&self, ctx: &mut FnCtx, name: &str) {
        if let Some(slot) = ctx.declare_var(name) {
            ctx.emit(Op::StoreLocal(slot));
        } else {
            ctx.emit(Op::StoreThisMemberIgnore(name.to_string()));
        }
    }

    /// Hoist top-level `property` declarations into the script prologue:
    /// reference TJS2 registers them on the context object when it is created,
    /// so `&laterProperty` / `laterProperty` resolve even before the textual
    /// declaration point.
    fn emit_top_property_hoists(
        &mut self,
        ctx: &mut FnCtx,
        body: &[Stmt],
    ) -> Result<(), CompileError> {
        let mut props: Vec<&Stmt> = Vec::new();
        collect_top_property_decls(body, &mut props);
        for stmt in props {
            if let Stmt::Property {
                name,
                getter,
                setter,
            } = stmt
            {
                let get_idx = match getter {
                    Some(m) => Some(self.compile_function(
                        &format!("{} (getter)", name),
                        m.params.clone(),
                        false,
                        &m.body,
                        false,
                    )?),
                    None => None,
                };
                let set_idx = match setter {
                    Some(m) => Some(self.compile_function(
                        &format!("{} (setter)", name),
                        m.params.clone(),
                        false,
                        &m.body,
                        false,
                    )?),
                    None => None,
                };
                ctx.emit(Op::DefineProperty(name.clone(), get_idx, set_idx));
            }
        }
        Ok(())
    }

    fn emit_hoisted<'a, I>(
        &mut self,
        ctx: &mut FnCtx,
        stmts: I,
    ) -> Result<(), CompileError>
    where
        I: IntoIterator<Item = &'a Stmt>,
    {
        for s in stmts {
            if let Stmt::FuncDecl {
                name,
                params,
                unnamed_rest,
                body,
            } = s
            {
                let idx =
                    self.compile_function(name, params.clone(), *unnamed_rest, body, false)?;
                if !ctx.is_top {
                    ctx.nested_decls.push((name.clone(), idx));
                }
                ctx.emit(Op::MakeClosure(idx));
                let local_scope = ctx.current_scope_local();
                if !local_scope && ctx.slot(name).is_none() {
                    // Non-local function declarations are bound to the current
                    // `this` when registered (reference VM_CHGTHIS in
                    // RegisterFunction); class declarations stay unbound.
                    ctx.emit(Op::LoadThis);
                    ctx.emit(Op::InContextOf);
                }
                self.emit_store_decl(ctx, name);
                ctx.emit(Op::Pop);
            }
        }
        Ok(())
    }

    /// Emit statements in the current scope (used by switch cases, whose
    /// bodies share the switch's block scope).
    fn emit_stmts(&mut self, ctx: &mut FnCtx, stmts: &[Stmt]) -> Result<(), CompileError> {
        // Top-level function declarations were already registered on `this`
        // by the script prologue (including those nested in blocks), so they
        // must not be emitted again as block-local functions here.
        if !ctx.is_top {
            self.emit_hoisted(ctx, stmts)?;
        }
        for stmt in stmts {
            if !matches!(stmt, Stmt::FuncDecl { .. }) {
                self.emit_stmt(ctx, stmt)?;
            }
        }
        Ok(())
    }

    fn emit_block(&mut self, ctx: &mut FnCtx, stmts: &[Stmt]) -> Result<(), CompileError> {
        ctx.enter_scope(true);
        let r = self.emit_stmts(ctx, stmts);
        ctx.exit_scope();
        r
    }

    /// Push the innermost `with` object (receiver for `.member` syntax).
    fn emit_with_object(&self, ctx: &mut FnCtx) -> Result<(), CompileError> {
        match ctx.with_slots.last() {
            Some(&slot) => {
                ctx.emit(Op::LoadLocal(slot));
                Ok(())
            }
            // Original T_WITHDOT_PROXY falls through to T_GLOBAL when no
            // enclosing `with` exists: the implicit receiver is the global object.
            None => {
                ctx.emit(Op::LoadGlobal);
                Ok(())
            }
        }
    }

    /// Emit a read of `name`: a local slot if bound in this function, otherwise
    /// `this.<name>` (TJS2's rule for unresolved identifiers).
    fn emit_load_name(&self, ctx: &mut FnCtx, name: &str) {
        match ctx.slot(name) {
            Some(slot) => {
                ctx.emit(Op::LoadLocal(slot));
            }
            None => {
                ctx.emit(Op::LoadThisMember(name.to_string()));
            }
        }
    }

    /// Emit a write of `name` (leaves the stored value on the stack).
    fn emit_store_name(&self, ctx: &mut FnCtx, name: &str) {
        match ctx.slot(name) {
            Some(slot) => {
                ctx.emit(Op::StoreLocal(slot));
            }
            None => {
                ctx.emit(Op::StoreThisMember(name.to_string()));
            }
        }
    }

    /// Emit a `var` declaration binding: declares in the current block scope
    /// (shadowing an outer binding of the same name), or creates/replaces the
    /// member on `this` in a non-local (top-level / class-body) scope.
    fn emit_var_store_name(&self, ctx: &mut FnCtx, name: &str) {
        if let Some(slot) = ctx.declare_var(name) {
            ctx.emit(Op::StoreLocal(slot));
        } else {
            ctx.emit(Op::StoreThisMemberIgnore(name.to_string()));
        }
    }

    fn emit_stmt(&mut self, ctx: &mut FnCtx, stmt: &Stmt) -> Result<(), CompileError> {
        match stmt {
            Stmt::Empty => Ok(()),
            Stmt::Var(items) => {
                for (name, init) in items {
                    match init {
                        Some(e) => self.emit_expr(ctx, e)?,
                        None => {
                            ctx.emit(Op::ConstVoid);
                        }
                    }
                    self.emit_var_store_name(ctx, name);
                    ctx.emit(Op::Pop);
                }
                Ok(())
            }
            Stmt::Expr(e) => self.emit_expr_discard(ctx, e),
            Stmt::Block(stmts) => self.emit_block(ctx, stmts),
            Stmt::If { cond, then, else_ } => {
                self.emit_expr(ctx, cond)?;
                let jf = ctx.emit(Op::JumpIfFalse(0));
                self.emit_stmt(ctx, then)?;
                match else_ {
                    Some(else_stmt) => {
                        let jmp_end = ctx.jump_placeholder();
                        let else_pc = ctx.here();
                        ctx.patch_jump(jf, else_pc);
                        self.emit_stmt(ctx, else_stmt)?;
                        let end = ctx.here();
                        ctx.patch_jump(jmp_end, end);
                    }
                    None => {
                        let end = ctx.here();
                        ctx.patch_jump(jf, end);
                    }
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                let top = ctx.here();
                self.emit_expr(ctx, cond)?;
                let jf_end = ctx.emit(Op::JumpIfFalse(0));
                let loop_finally_depth = ctx.finally_stack.len();
                ctx.loops.push(LoopCtx {
                    break_patches: Vec::new(),
                    continue_patches: Vec::new(),
                    is_loop: true,
                    finally_depth: loop_finally_depth,
                });
                self.emit_stmt(ctx, body)?;
                let loop_ctx = ctx.loops.pop().unwrap();
                for p in loop_ctx.continue_patches {
                    ctx.patch_jump(p, top);
                }
                ctx.emit(Op::Jump(top));
                let end = ctx.here();
                ctx.patch_jump(jf_end, end);
                for p in loop_ctx.break_patches {
                    ctx.patch_jump(p, end);
                }
                Ok(())
            }
            Stmt::DoWhile { body, cond } => {
                let top = ctx.here();
                let loop_finally_depth = ctx.finally_stack.len();
                ctx.loops.push(LoopCtx {
                    break_patches: Vec::new(),
                    continue_patches: Vec::new(),
                    is_loop: true,
                    finally_depth: loop_finally_depth,
                });
                self.emit_stmt(ctx, body)?;
                let cont = ctx.here();
                self.emit_expr(ctx, cond)?;
                ctx.emit(Op::JumpIfTrue(top));
                let loop_ctx = ctx.loops.pop().unwrap();
                let end = ctx.here();
                for p in loop_ctx.continue_patches {
                    ctx.patch_jump(p, cont);
                }
                for p in loop_ctx.break_patches {
                    ctx.patch_jump(p, end);
                }
                Ok(())
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                // Reference EnterForCode pushes a block scope around the
                // init, condition, body and step clauses.
                ctx.enter_scope(true);
                let r = (|| -> Result<(), CompileError> {
                    if let Some(init) = init {
                        self.emit_stmt(ctx, init)?;
                    }
                    let top = ctx.here();
                    let jf_end = if let Some(cond) = cond {
                        self.emit_expr(ctx, cond)?;
                        Some(ctx.emit(Op::JumpIfFalse(0)))
                    } else {
                        None
                    };
                    let loop_finally_depth = ctx.finally_stack.len();
                    ctx.loops.push(LoopCtx {
                        break_patches: Vec::new(),
                        continue_patches: Vec::new(),
                        is_loop: true,
                        finally_depth: loop_finally_depth,
                    });
                    self.emit_stmt(ctx, body)?;
                    let cont = ctx.here();
                    if let Some(step) = step {
                        self.emit_expr_discard(ctx, step)?;
                    }
                    ctx.emit(Op::Jump(top));
                    let loop_ctx = ctx.loops.pop().unwrap();
                    let end = ctx.here();
                    if let Some(jf) = jf_end {
                        ctx.patch_jump(jf, end);
                    }
                    for p in loop_ctx.continue_patches {
                        ctx.patch_jump(p, cont);
                    }
                    for p in loop_ctx.break_patches {
                        ctx.patch_jump(p, end);
                    }
                    Ok(())
                })();
                ctx.exit_scope();
                r
            }
            Stmt::Break => {
                let Some(target_depth) = ctx.loops.last().map(|l| l.finally_depth) else {
                    return Err(CompileError::new(0, "'break' outside of a loop"));
                };
                self.emit_finally_cleanup(ctx, target_depth)?;
                let p = ctx.jump_placeholder();
                if let Some(l) = ctx.loops.last_mut() {
                    l.break_patches.push(p);
                }
                Ok(())
            }
            Stmt::Continue => {
                let Some(idx) = ctx.loops.iter().rposition(|l| l.is_loop) else {
                    return Err(CompileError::new(0, "'continue' outside of a loop"));
                };
                let target_depth = ctx.loops[idx].finally_depth;
                self.emit_finally_cleanup(ctx, target_depth)?;
                let p = ctx.jump_placeholder();
                ctx.loops[idx].continue_patches.push(p);
                Ok(())
            }
            Stmt::Return(value) => {
                match value {
                    Some(e) => self.emit_expr(ctx, e)?,
                    None => {
                        ctx.emit(Op::ConstVoid);
                    }
                }
                self.emit_finally_cleanup(ctx, 0)?;
                ctx.emit(Op::Return);
                Ok(())
            }
            Stmt::Throw(e) => {
                self.emit_expr(ctx, e)?;
                ctx.emit(Op::Throw);
                Ok(())
            }
            Stmt::Try {
                body,
                catch,
                finally,
            } => self.emit_try(ctx, body, catch, finally),
            Stmt::Switch { value, cases } => {
                let t = ctx.temp();
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::StoreLocal(t));
                ctx.emit(Op::Pop);

                // Reference EnterSwitchCode pushes a block scope covering all
                // case bodies (declarations are visible across cases and leave
                // scope after the switch).
                ctx.enter_scope(true);
                let r = (|| -> Result<(), CompileError> {
                    let mut case_jumps: Vec<Option<usize>> = Vec::with_capacity(cases.len());
                    let mut default_idx: Option<usize> = None;
                    for (i, case) in cases.iter().enumerate() {
                        match &case.value {
                            Some(v) => {
                                ctx.emit(Op::LoadLocal(t));
                                self.emit_expr(ctx, v)?;
                                // Original `switch` compares with NormalCompare (==).
                                ctx.emit(Op::Binary(BinOp::Eq));
                                let j = ctx.emit(Op::JumpIfTrue(0));
                                case_jumps.push(Some(j));
                            }
                            None => {
                                default_idx = Some(i);
                                case_jumps.push(None);
                            }
                        }
                    }
                    let no_match = ctx.jump_placeholder();

                    let switch_finally_depth = ctx.finally_stack.len();
                    ctx.loops.push(LoopCtx {
                        break_patches: Vec::new(),
                        continue_patches: Vec::new(),
                        is_loop: false,
                        finally_depth: switch_finally_depth,
                    });
                    let mut body_pcs: Vec<u32> = Vec::with_capacity(cases.len());
                    for (i, case) in cases.iter().enumerate() {
                        let pc = ctx.here();
                        body_pcs.push(pc);
                        if let Some(j) = case_jumps[i] {
                            ctx.patch_jump(j, pc);
                        }
                        self.emit_stmts(ctx, &case.body)?;
                    }
                    let switch_ctx = ctx.loops.pop().unwrap();
                    let end = ctx.here();
                    let no_match_target = default_idx.map(|i| body_pcs[i]).unwrap_or(end);
                    ctx.patch_jump(no_match, no_match_target);
                    for p in switch_ctx.break_patches {
                        ctx.patch_jump(p, end);
                    }
                    Ok(())
                })();
                ctx.exit_scope();
                r
            }
            Stmt::With { expr, body } => {
                let slot = ctx.temp();
                self.emit_expr(ctx, expr)?;
                ctx.emit(Op::StoreLocal(slot));
                ctx.emit(Op::Pop);
                ctx.with_slots.push(slot);
                let r = self.emit_stmt(ctx, body);
                ctx.with_slots.pop();
                r
            }
            Stmt::Property {
                name,
                getter,
                setter,
            } => {
                let get_idx = match getter {
                    Some(m) => Some(self.compile_function_with(
                        &format!("{} (getter)", name),
                        m.params.clone(),
                        false,
                        &m.body,
                        false,
                        false,
                    )?),
                    None => None,
                };
                let set_idx = match setter {
                    Some(m) => Some(self.compile_function_with(
                        &format!("{} (setter)", name),
                        m.params.clone(),
                        false,
                        &m.body,
                        false,
                        false,
                    )?),
                    None => None,
                };
                if ctx.is_top {
                    // Top-level properties are hoisted to the script prologue
                    // (emit_top_property_hoists); nothing to do at this point.
                    let _ = (get_idx, set_idx);
                } else {
                    ctx.nested_props.push(PropertyTemplate {
                        name: name.clone(),
                        getter: get_idx,
                        setter: set_idx,
                    });
                }
                Ok(())
            }
            Stmt::FuncDecl { .. } => Ok(()),
            Stmt::ClassDecl {
                name,
                bases,
                members,
            } => {
                if ctx.is_top {
                    // The class object is created in the hoisting prologue;
                    // `extends` bases are evaluated lazily at instantiation
                    // like the reference class context.
                    Ok(())
                } else {
                    self.emit_class(ctx, name, bases, members)?;
                    self.emit_store_decl(ctx, name);
                    ctx.emit(Op::Pop);
                    Ok(())
                }
            }
        }
    }

    fn emit_try(
        &mut self,
        ctx: &mut FnCtx,
        body: &Stmt,
        catch: &Option<(Option<String>, Box<Stmt>)>,
        finally: &Option<Box<Stmt>>,
    ) -> Result<(), CompileError> {
        let finally_stmt: Option<Stmt> = finally.as_ref().map(|b| (**b).clone());
        let boundary_try_depth = ctx.try_depth;
        let loop_depth = ctx.loops.len();
        let with_depth = ctx.with_slots.len();

        // ---- try body (protected by handler H1) ----
        let h_try = ctx.handlers.len() as u32;
        ctx.handlers.push(TryHandler {
            start: 0,
            end: 0,
            catch: 0,
        });
        ctx.emit(Op::PushTry(h_try));
        let try_start = ctx.here();
        ctx.try_depth += 1;
        if let Some(fb) = &finally_stmt {
            ctx.finally_stack.push(FinallyCtx {
                block: fb.clone(),
                loop_depth,
                try_depth: boundary_try_depth,
                with_depth,
            });
        }
        let body_result = self.emit_stmt(ctx, body);
        if finally_stmt.is_some() {
            ctx.finally_stack.pop();
        }
        ctx.try_depth -= 1;
        body_result?;
        let try_end = ctx.here();
        ctx.emit(Op::PopTry);

        let mut h_catch: Option<(u32, u32, u32)> = None;
        if let Some((catch_name, catch_body)) = catch {
            let jmp_normal = ctx.jump_placeholder();
            let catch_pc = ctx.here();
            {
                let h = &mut ctx.handlers[h_try as usize];
                h.start = try_start;
                h.end = try_end;
                h.catch = catch_pc;
            }
            let catch_scope = if let Some(name) = catch_name {
                // Reference EnterCatchCode enters a block scope and declares
                // the catch receiver variable in it.
                ctx.enter_scope(true);
                let slot = ctx.declare_var(name).ok_or_else(|| {
                    CompileError::new(0, "internal error: catch binding slot missing")
                })?;
                ctx.emit(Op::StoreLocal(slot));
                ctx.emit(Op::Pop);
                true
            } else {
                ctx.emit(Op::Pop);
                false
            };
            let protect_catch = finally_stmt.is_some();
            let mut h_catch_idx: Option<u32> = None;
            if protect_catch {
                let idx = ctx.handlers.len() as u32;
                ctx.handlers.push(TryHandler {
                    start: 0,
                    end: 0,
                    catch: 0,
                });
                ctx.emit(Op::PushTry(idx));
                ctx.try_depth += 1;
                ctx.finally_stack.push(FinallyCtx {
                    block: finally_stmt.clone().unwrap(),
                    loop_depth,
                    try_depth: boundary_try_depth,
                    with_depth,
                });
                h_catch_idx = Some(idx);
            }
            let catch_start = ctx.here();
            let catch_result = self.emit_stmt(ctx, catch_body);
            if catch_scope {
                ctx.exit_scope();
            }
            let catch_end = ctx.here();
            if let Some(idx) = h_catch_idx {
                ctx.finally_stack.pop();
                ctx.try_depth -= 1;
                ctx.emit(Op::PopTry);
                h_catch = Some((idx, catch_start, catch_end));
            }
            catch_result?;
            let target = ctx.here();
            ctx.patch_jump(jmp_normal, target);
        } else if finally_stmt.is_none() {
            return Err(CompileError::new(0, "try requires catch or finally"));
        }

        if let Some(fb) = &finally_stmt {
            let exc_slot = ctx.temp();

            // Normal-completion path: run finally, then continue.
            self.emit_stmt(ctx, fb)?;
            let jmp_end = ctx.jump_placeholder();

            // Exceptional path: incoming exception is on the stack; run
            // finally and rethrow it.
            let exc_pc = ctx.here();
            if let Some((idx, start, end)) = h_catch {
                let h = &mut ctx.handlers[idx as usize];
                h.start = start;
                h.end = end;
                h.catch = exc_pc;
            } else {
                let h = &mut ctx.handlers[h_try as usize];
                h.start = try_start;
                h.end = try_end;
                h.catch = exc_pc;
            }
            ctx.emit(Op::StoreLocal(exc_slot));
            ctx.emit(Op::Pop);
            self.emit_stmt(ctx, fb)?;
            ctx.emit(Op::LoadLocal(exc_slot));
            ctx.emit(Op::Throw);

            let end = ctx.here();
            ctx.patch_jump(jmp_end, end);
        }
        Ok(())
    }

    /// Emit inline copies of active `finally` blocks (innermost first) for
    /// abrupt exits (`return` / `break` / `continue`). `target_depth` is the
    /// `finally_stack` depth that remains active after the transfer.
    fn emit_finally_cleanup(
        &mut self,
        ctx: &mut FnCtx,
        target_depth: usize,
    ) -> Result<(), CompileError> {
        let base = target_depth.min(ctx.finally_stack.len());
        if base == ctx.finally_stack.len() {
            return Ok(());
        }
        let cleanup: Vec<FinallyCtx> = ctx.finally_stack[base..].to_vec();
        let mut cur_try_depth = ctx.try_depth;
        for i in (0..cleanup.len()).rev() {
            let fctx = cleanup[i].clone();
            while cur_try_depth > fctx.try_depth {
                ctx.emit(Op::PopTry);
                cur_try_depth -= 1;
            }
            let idx = base + i;
            let saved_finallys = ctx.finally_stack.split_off(idx);
            let saved_loops = if ctx.loops.len() > fctx.loop_depth {
                ctx.loops.split_off(fctx.loop_depth)
            } else {
                Vec::new()
            };
            let saved_withs = if ctx.with_slots.len() > fctx.with_depth {
                ctx.with_slots.split_off(fctx.with_depth)
            } else {
                Vec::new()
            };
            let saved_try_depth = ctx.try_depth;
            ctx.try_depth = fctx.try_depth;
            let r = self.emit_stmt(ctx, &fctx.block);
            ctx.try_depth = saved_try_depth;
            ctx.with_slots.extend(saved_withs);
            ctx.loops.extend(saved_loops);
            ctx.finally_stack.extend(saved_finallys);
            r?;
        }
        Ok(())
    }

    fn emit_class(
        &mut self,
        ctx: &mut FnCtx,
        name: &str,
        bases: &[Expr],
        members: &[Stmt],
    ) -> Result<(), CompileError> {
        let tpl_idx = self.compile_class_template(name, bases, members)?;
        ctx.emit(Op::MakeClass(tpl_idx));
        Ok(())
    }

    /// Hoist all top-level class declarations into the script prologue as
    /// deferred class objects (reference TJS2 registers classes in
    /// `NonLocalFunctionDeclVector` before any user code runs, so code that
    /// runs earlier in the source can reference later class declarations).
    fn emit_top_class_hoists(
        &mut self,
        ctx: &mut FnCtx,
        stmts: &[Stmt],
    ) -> Result<(), CompileError> {
        let mut decls: Vec<&Stmt> = Vec::new();
        collect_top_class_decls(stmts, &mut decls);
        for stmt in decls {
            if let Stmt::ClassDecl { name, bases, members } = stmt {
                let tpl_idx = self.compile_class_template(name, bases, members)?;
                ctx.emit(Op::MakeClassDeferred(tpl_idx));
                self.emit_store_decl(ctx, name);
                ctx.emit(Op::Pop);
            }
        }
        Ok(())
    }

    fn compile_class_template(
        &mut self,
        name: &str,
        bases: &[Expr],
        members: &[Stmt],
    ) -> Result<u32, CompileError> {
        enum ClassItem {
            FieldInit(String, Option<Expr>),
            Stmt(Stmt),
        }

        let mut fields: Vec<String> = Vec::new();
        let mut methods: Vec<(String, u32)> = Vec::new();
        let mut properties: Vec<PropertyTemplate> = Vec::new();
        let mut ctor_parts: Option<(Vec<Param>, bool, Vec<Stmt>)> = None;
        let mut class_items: Vec<ClassItem> = Vec::new();

        for m in members {
            match m {
                Stmt::Empty => {}
                Stmt::Var(items) => {
                    for (fname, init) in items {
                        fields.push(fname.clone());
                        class_items.push(ClassItem::FieldInit(fname.clone(), init.clone()));
                    }
                }
                Stmt::FuncDecl {
                    name: mname,
                    params,
                    unnamed_rest,
                    body,
                } => {
                    if mname == name {
                        ctor_parts = Some((params.clone(), *unnamed_rest, body.clone()));
                    } else {
                        let idx = self.compile_function(
                            mname,
                            params.clone(),
                            *unnamed_rest,
                            body,
                            false,
                        )?;
                        methods.push((mname.clone(), idx));
                    }
                }
                Stmt::Property {
                    name: pname,
                    getter,
                    setter,
                } => {
                    let getter_idx = match getter {
                        Some(m) => Some(self.compile_function_with(
                            &format!("{} (getter)", pname),
                            m.params.clone(),
                            false,
                            &m.body,
                            false,
                            false,
                        )?),
                        None => None,
                    };
                    let setter_idx = match setter {
                        Some(m) => Some(self.compile_function_with(
                            &format!("{} (setter)", pname),
                            m.params.clone(),
                            false,
                            &m.body,
                            false,
                            false,
                        )?),
                        None => None,
                    };
                    properties.push(PropertyTemplate {
                        name: pname.clone(),
                        getter: getter_idx,
                        setter: setter_idx,
                    });
                }
                other => {
                    let mut nested = Vec::new();
                    let stripped = strip_class_nested_funcs(other, &mut nested);
                    for f in nested {
                        if let Stmt::FuncDecl {
                            name: mname,
                            params,
                            unnamed_rest,
                            body,
                        } = f
                        {
                            if mname == name {
                                ctor_parts = Some((params, unnamed_rest, body));
                            } else {
                                let idx = self.compile_function(
                                    &mname,
                                    params,
                                    unnamed_rest,
                                    &body,
                                    false,
                                )?;
                                methods.push((mname, idx));
                            }
                        }
                    }
                    class_items.push(ClassItem::Stmt(stripped));
                }
            }
        }

        // Separate class initialiser (field initialisers and class-body
        // statements, run base-first on each new instance) from the user
        // constructor body: `super.Base(...)` must not re-run Base's field
        // initialisers.
        let extra_stmts: Vec<Stmt> = class_items
            .iter()
            .filter_map(|it| match it {
                ClassItem::Stmt(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        let mut ictx = FnCtx::new(true, false);
        // Class-body level: declarations at this level become members on
        // `this` (reference class base namespace level 2); nested blocks
        // push local scopes.
        ictx.enter_scope(false);
        self.emit_hoisted(&mut ictx, &extra_stmts)?;
        for item in &class_items {
            match item {
                ClassItem::FieldInit(fname, init) => {
                    ictx.emit(Op::LoadThis);
                    match init {
                        Some(e) => self.emit_expr(&mut ictx, e)?,
                        None => {
                            ictx.emit(Op::ConstVoid);
                        }
                    }
                    // Class-body `var` declarations are raw member writes
                    // (reference class-body declaration uses TJS_IGNOREPROP):
                    // a derived class field replaces an inherited accessor.
                    ictx.emit(Op::SetMemberIgnore(fname.clone()));
                    ictx.emit(Op::Pop);
                }
                ClassItem::Stmt(s) => {
                    if !matches!(s, Stmt::FuncDecl { .. }) {
                        if let Stmt::ClassDecl {
                            name: cname,
                            bases: cbases,
                            members: cmembers,
                        } = s
                        {
                            ictx.emit(Op::LoadThis);
                            self.emit_class(&mut ictx, cname, cbases, cmembers)?;
                            ictx.emit(Op::SetMember(cname.clone()));
                            ictx.emit(Op::Pop);
                        } else {
                            self.emit_stmt(&mut ictx, s)?;
                        }
                    }
                }
            }
        }
        ictx.emit(Op::ConstVoid);
        ictx.emit(Op::Return);
        let init_idx = self.functions.len() as u32;
        self.functions.push(RawFunction {
            name: format!("{} (init)", name),
            params: Vec::new(),
            collapse_param: None,
            unnamed_rest_base: 0,
            local_count: ictx.next_slot,
            code: ictx.code,
            handlers: ictx.handlers,
            out_calls: ictx.out_calls,
            nested_decls: ictx.nested_decls,
            nested_props: ictx.nested_props,
        });

        // A class only defines a constructor member when the class body
        // declares a function named after the class. Without one, `new`
        // resolves the class-name member through the base classes like the
        // reference CreateNew (e.g. `class BGM extends BGMORIGINAL {}` uses
        // BGMORIGINAL's `BGM(owner)`).
        let ctor_idx = if let Some((params, unnamed_rest, body)) = ctor_parts {
            let mut cctx = FnCtx::new(true, false);
            cctx.enter_scope(true);
            for p in &params {
                cctx.declare_var(&p.name);
            }
            if (params.len() as u32) > cctx.next_slot {
                cctx.next_slot = params.len() as u32;
            }
            self.emit_param_defaults(&mut cctx, &params)?;
            cctx.enter_scope(true);
            self.emit_hoisted(&mut cctx, &body)?;
            for s in &body {
                if !matches!(s, Stmt::FuncDecl { .. }) {
                    self.emit_stmt(&mut cctx, s)?;
                }
            }
            cctx.emit(Op::ConstVoid);
            cctx.emit(Op::Return);
            let param_names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let collapse_param = params
                .iter()
                .position(|p| p.collapse)
                .map(|i| i as u32);
            let unnamed_rest_base = if unnamed_rest {
                params.len() as u32
            } else {
                0
            };
            let idx = self.functions.len() as u32;
            self.functions.push(RawFunction {
                name: name.to_string(),
                params: param_names,
                collapse_param,
                unnamed_rest_base,
                local_count: cctx.next_slot,
                code: cctx.code,
                handlers: cctx.handlers,
                out_calls: cctx.out_calls,
                nested_decls: cctx.nested_decls,
                nested_props: cctx.nested_props,
            });
            Some(idx)
        } else {
            None
        };

        let base_init = if bases.is_empty() {
            None
        } else {
            // Base expressions are evaluated in their own class-style context
            // at instantiation time (reference TJS2 compiles `extends` into
            // the class context, so unresolved bases only fail on `new`).
            let mut bctx = FnCtx::new(false, false);
            let arr = bctx.temp();
            bctx.emit(Op::LoadGlobal);
            bctx.emit(Op::GetMember("Array".to_string()));
            bctx.emit(Op::New(Argc::Count(0)));
            bctx.emit(Op::StoreLocal(arr));
            bctx.emit(Op::Pop);
            for (i, b) in bases.iter().enumerate() {
                bctx.emit(Op::LoadLocal(arr));
                bctx.emit(Op::ConstInt(i as i64));
                self.emit_expr(&mut bctx, b)?;
                bctx.emit(Op::SetIndex);
                bctx.emit(Op::Pop);
            }
            bctx.emit(Op::LoadLocal(arr));
            bctx.emit(Op::Return);
            let idx = self.functions.len() as u32;
            self.functions.push(RawFunction {
                name: format!("{} (bases)", name),
                params: Vec::new(),
                collapse_param: None,
                unnamed_rest_base: 0,
                local_count: bctx.next_slot,
                code: bctx.code,
                handlers: bctx.handlers,
                out_calls: bctx.out_calls,
                nested_decls: bctx.nested_decls,
                nested_props: bctx.nested_props,
            });
            Some(idx)
        };
        let tpl_idx = self.classes.len() as u32;
        self.classes.push(ClassTemplate {
            name: name.to_string(),
            base_count: 0,
            base_init,
            fields,
            methods,
            properties,
            init: Some(init_idx),
            ctor: ctor_idx,
        });
        Ok(tpl_idx)
    }

    /// Emit argument expressions and return how the VM should obtain the
    /// callee's argument list (`...` forwards the current frame's arguments;
    /// `expr *` / `*` use the original `-2` descriptor-style expansion).
    fn emit_call_args(
        &mut self,
        ctx: &mut FnCtx,
        args: &[CallArg],
    ) -> Result<Argc, CompileError> {
        if let [CallArg::Omit] = args {
            if !ctx.allow_omit {
                return Err(CompileError::new(0, "\"...\" is used out of functions"));
            }
            return Ok(Argc::Omit);
        }
        let has_expand = args
            .iter()
            .any(|a| matches!(a, CallArg::Expand(_) | CallArg::ExpandUnnamed));
        if !has_expand {
            for a in args {
                match a {
                    CallArg::Expr(e) => self.emit_expr(ctx, e)?,
                    CallArg::Omit => {
                        return Err(CompileError::new(0, "\"...\" must be the only argument"))
                    }
                    CallArg::Expand(_) | CallArg::ExpandUnnamed => {}
                }
            }
            return Ok(Argc::Count(args.len() as u32));
        }
        let mut kinds = Vec::with_capacity(args.len());
        for a in args {
            match a {
                CallArg::Expr(e) => {
                    self.emit_expr(ctx, e)?;
                    kinds.push(CallArgKind::Value);
                }
                CallArg::Expand(e) => {
                    self.emit_expr(ctx, e)?;
                    kinds.push(CallArgKind::ExpandArray);
                }
                CallArg::ExpandUnnamed => kinds.push(CallArgKind::ExpandUnnamed),
                CallArg::Omit => {
                    return Err(CompileError::new(0, "\"...\" must be the only argument"))
                }
            }
        }
        Ok(Argc::Args(kinds))
    }

    /// Emit an expression whose value is discarded. Statement `e!` uses the
    /// side-effect-only eval mode (`VM_EEXP`): the string is executed as a
    /// top-level script in the current `this` (reference `EvalExpression` with
    /// a null result).
    fn emit_expr_discard(&mut self, ctx: &mut FnCtx, expr: &Expr) -> Result<(), CompileError> {
        if let Expr::Eval(inner) = expr {
            self.emit_expr(ctx, inner)?;
            ctx.emit(Op::EvalVoid);
            ctx.emit(Op::Pop);
            return Ok(());
        }
        if let Expr::Call { callee, args } = expr {
            // Reference codegen uses destination register 0 for calls whose
            // value is discarded, passing a NULL result pointer to the callee
            // (`Scripts.eval` relies on this to compile its source as a
            // script rather than a `return` expression).
            return self.emit_call(ctx, callee, args, true);
        }
        if let Expr::Update { inc, target, .. } = expr {
            // A discarded postfix update can be emitted as a prefix update:
            // the old value is never observed.
            let wrapped = Expr::Update {
                inc: *inc,
                prefix: true,
                target: target.clone(),
            };
            self.emit_expr(ctx, &wrapped)?;
            ctx.emit(Op::Pop);
            return Ok(());
        }
        self.emit_expr(ctx, expr)?;
        ctx.emit(Op::Pop);
        Ok(())
    }

    /// Emit a call expression. `discard` selects the result-discarded
    /// instruction variant (reference `CALL`/`CALLD`/`CALLI` with
    /// destination register 0), which native methods observe through
    /// `Vm::native_result_discarded`.
    fn emit_call(
        &mut self,
        ctx: &mut FnCtx,
        callee: &Expr,
        args: &[CallArg],
        discard: bool,
    ) -> Result<(), CompileError> {
        if let Expr::Ident(name) = callee {
            if ctx.slot(name).is_none() {
                // A non-local bare call is a direct method call on the
                // this-proxy in the reference VM (`T_THIS_PROXY . name`
                // with VM_CALLD), whose FuncCall falls back to the
                // global object when `this` has no such member.
                let argc = self.emit_call_args(ctx, args)?;
                let op = if discard {
                    Op::CallThisMethodVoid(name.clone(), argc.clone())
                } else {
                    Op::CallThisMethod(name.clone(), argc.clone())
                };
                let pc = ctx.emit(op);
                record_call_out_args(ctx, pc, args, &argc);
                return Ok(());
            }
        }
        if let Expr::WithMember(name) = callee {
            self.emit_with_object(ctx)?;
            let argc = self.emit_call_args(ctx, args)?;
            let op = if discard {
                Op::CallMethodVoid(name.clone(), argc.clone())
            } else {
                Op::CallMethod(name.clone(), argc.clone())
            };
            let pc = ctx.emit(op);
            record_call_out_args(ctx, pc, args, &argc);
            return Ok(());
        }
        if let Expr::Member { object, name } = callee {
            if matches!(object.as_ref(), Expr::Super) {
                ctx.emit(Op::ConstStr(Rc::from(name.as_str())));
                let argc = self.emit_call_args(ctx, args)?;
                let op = if discard {
                    Op::CallSuperMethodVoid(argc.clone())
                } else {
                    Op::CallSuperMethod(argc.clone())
                };
                let pc = ctx.emit(op);
                record_call_out_args(ctx, pc, args, &argc);
                return Ok(());
            }
            self.emit_expr(ctx, object)?;
            let argc = self.emit_call_args(ctx, args)?;
            let op = if discard {
                Op::CallMethodVoid(name.clone(), argc.clone())
            } else {
                Op::CallMethod(name.clone(), argc.clone())
            };
            let pc = ctx.emit(op);
            record_call_out_args(ctx, pc, args, &argc);
        } else if let Expr::Index { object, index } = callee {
            if matches!(object.as_ref(), Expr::Super) {
                self.emit_expr(ctx, index)?;
                let argc = self.emit_call_args(ctx, args)?;
                let op = if discard {
                    Op::CallSuperMethodVoid(argc.clone())
                } else {
                    Op::CallSuperMethod(argc.clone())
                };
                let pc = ctx.emit(op);
                record_call_out_args(ctx, pc, args, &argc);
                return Ok(());
            }
            self.emit_expr(ctx, callee)?;
            let argc = self.emit_call_args(ctx, args)?;
            let op = if discard {
                Op::CallVoid(argc.clone())
            } else {
                Op::Call(argc.clone())
            };
            let pc = ctx.emit(op);
            record_call_out_args(ctx, pc, args, &argc);
        } else {
            self.emit_expr(ctx, callee)?;
            let argc = self.emit_call_args(ctx, args)?;
            let op = if discard {
                Op::CallVoid(argc.clone())
            } else {
                Op::Call(argc.clone())
            };
            let pc = ctx.emit(op);
            record_call_out_args(ctx, pc, args, &argc);
        }
        Ok(())
    }

    fn emit_expr(&mut self, ctx: &mut FnCtx, expr: &Expr) -> Result<(), CompileError> {
        match expr {
            Expr::Int(v) => {
                ctx.emit(Op::ConstInt(*v));
                Ok(())
            }
            Expr::Real(v) => {
                ctx.emit(Op::ConstReal(*v));
                Ok(())
            }
            Expr::Str(s) => {
                ctx.emit(Op::ConstStr(Rc::from(s.as_str())));
                Ok(())
            }
            Expr::Octet(b) => {
                ctx.emit(Op::ConstOctet(Rc::from(b.as_slice())));
                Ok(())
            }
            Expr::Regex(pattern, flags) => {
                // Same lowering as the original `T_REGEXP` codegen:
                //   global.RegExp, new RegExp(), ._compile("//flags/pattern")
                ctx.emit(Op::LoadGlobal);
                ctx.emit(Op::GetMember("RegExp".to_string()));
                ctx.emit(Op::New(Argc::Count(0)));
                ctx.emit(Op::Dup);
                ctx.emit(Op::ConstStr(Rc::from(format!("//{}/{}", flags, pattern))));
                ctx.emit(Op::CallMethod("_compile".to_string(), Argc::Count(1)));
                ctx.emit(Op::Pop);
                Ok(())
            }
            Expr::Void => {
                ctx.emit(Op::ConstVoid);
                Ok(())
            }
            Expr::Null => {
                ctx.emit(Op::ConstNull);
                Ok(())
            }
            Expr::This => {
                ctx.emit(Op::LoadThis);
                Ok(())
            }
            Expr::Super => {
                ctx.emit(Op::LoadSuper);
                Ok(())
            }
            Expr::Ident(name) => {
                if name == "global" && ctx.slot(name).is_none() {
                    ctx.emit(Op::LoadGlobal);
                } else {
                    self.emit_load_name(ctx, name);
                }
                Ok(())
            }
            Expr::WithMember(name) => {
                self.emit_with_object(ctx)?;
                ctx.emit(Op::GetMember(name.clone()));
                Ok(())
            }
            Expr::Array(items) => {
                // Same lowering as the original T_INLINEARRAY codegen:
                // global.Array, new Array(), then assign numeric members.
                ctx.emit(Op::LoadGlobal);
                ctx.emit(Op::GetMember("Array".to_string()));
                ctx.emit(Op::New(Argc::Count(0)));
                let t = ctx.temp();
                ctx.emit(Op::StoreLocal(t));
                ctx.emit(Op::Pop);
                for (i, item) in items.iter().enumerate() {
                    ctx.emit(Op::LoadLocal(t));
                    ctx.emit(Op::ConstInt(i as i64));
                    self.emit_expr(ctx, item)?;
                    ctx.emit(Op::SetIndex);
                    ctx.emit(Op::Pop);
                }
                ctx.emit(Op::LoadLocal(t));
                Ok(())
            }
            Expr::Object(entries) => {
                // Same lowering as the original T_INLINEDIC codegen:
                // global.Dictionary, new Dictionary(), then assign members.
                ctx.emit(Op::LoadGlobal);
                ctx.emit(Op::GetMember("Dictionary".to_string()));
                ctx.emit(Op::New(Argc::Count(0)));
                let t = ctx.temp();
                ctx.emit(Op::StoreLocal(t));
                ctx.emit(Op::Pop);
                for (key, value) in entries {
                    ctx.emit(Op::LoadLocal(t));
                    self.emit_expr(ctx, key)?;
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::SetIndex);
                    ctx.emit(Op::Pop);
                }
                ctx.emit(Op::LoadLocal(t));
                Ok(())
            }
            Expr::Unary { op, expr } => {
                if *op == UnOp::TypeOf {
                    match expr.as_ref() {
                        Expr::Member { object, name } => {
                            self.emit_expr(ctx, object)?;
                            ctx.emit(Op::TypeOfMember(name.clone()));
                            return Ok(());
                        }
                        Expr::WithMember(name) => {
                            self.emit_with_object(ctx)?;
                            ctx.emit(Op::TypeOfMember(name.clone()));
                            return Ok(());
                        }
                        Expr::Index { object, index } => {
                            self.emit_expr(ctx, object)?;
                            self.emit_expr(ctx, index)?;
                            ctx.emit(Op::TypeOfIndex);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                self.emit_expr(ctx, expr)?;
                ctx.emit(Op::Unary(*op));
                Ok(())
            }
            Expr::Binary { op, left, right } => {
                self.emit_expr(ctx, left)?;
                self.emit_expr(ctx, right)?;
                ctx.emit(Op::Binary(*op));
                Ok(())
            }
            Expr::Logical { and, left, right } => {
                self.emit_expr(ctx, left)?;
                let short = if *and {
                    ctx.emit(Op::JumpIfFalse(0))
                } else {
                    ctx.emit(Op::JumpIfTrue(0))
                };
                self.emit_expr(ctx, right)?;
                let short_rhs = if *and {
                    ctx.emit(Op::JumpIfFalse(0))
                } else {
                    ctx.emit(Op::JumpIfTrue(0))
                };
                ctx.emit(Op::ConstInt(if *and { 1 } else { 0 }));
                let jmp_end = ctx.jump_placeholder();
                let short_target = ctx.here();
                ctx.patch_jump(short, short_target);
                ctx.patch_jump(short_rhs, short_target);
                ctx.emit(Op::ConstInt(if *and { 0 } else { 1 }));
                let end = ctx.here();
                ctx.patch_jump(jmp_end, end);
                Ok(())
            }
            Expr::Ternary {
                cond,
                then,
                else_,
            } => {
                self.emit_expr(ctx, cond)?;
                let jf = ctx.emit(Op::JumpIfFalse(0));
                self.emit_expr(ctx, then)?;
                let jmp_end = ctx.jump_placeholder();
                let else_pc = ctx.here();
                ctx.patch_jump(jf, else_pc);
                self.emit_expr(ctx, else_)?;
                let end = ctx.here();
                ctx.patch_jump(jmp_end, end);
                Ok(())
            }
            Expr::Assign { op, target, value } => self.emit_assign(ctx, *op, target, value),
            Expr::Comma(left, right) => {
                self.emit_expr_discard(ctx, left)?;
                self.emit_expr(ctx, right)?;
                Ok(())
            }
            Expr::If { expr, cond } => {
                self.emit_expr(ctx, cond)?;
                let jf = ctx.emit(Op::JumpIfFalse(0));
                self.emit_expr(ctx, expr)?;
                let jmp_end = ctx.jump_placeholder();
                let skipped = ctx.here();
                ctx.patch_jump(jf, skipped);
                ctx.emit(Op::ConstVoid);
                let end = ctx.here();
                ctx.patch_jump(jmp_end, end);
                Ok(())
            }
            Expr::Invalidate(e) => {
                self.emit_expr(ctx, e)?;
                ctx.emit(Op::Invalidate);
                Ok(())
            }
            Expr::IsValid(e) => {
                self.emit_expr(ctx, e)?;
                ctx.emit(Op::IsValid);
                Ok(())
            }
            Expr::Eval(inner) => {
                self.emit_expr(ctx, inner)?;
                ctx.emit(Op::Eval);
                Ok(())
            }
            Expr::Delete(target) => match target.as_ref() {
                Expr::WithMember(name) => {
                    self.emit_with_object(ctx)?;
                    ctx.emit(Op::DeleteMember(name.clone()));
                    Ok(())
                }
                _ => self.emit_delete(ctx, target),
            }
            Expr::IgnoreProp(inner) => match inner.as_ref() {
                Expr::WithMember(name) => {
                    self.emit_with_object(ctx)?;
                    ctx.emit(Op::GetMemberIgnore(name.clone()));
                    Ok(())
                }
                Expr::Member { object, name } => {
                    if matches!(object.as_ref(), Expr::Super) {
                        return Err(CompileError::new(0, "cannot raw-access a super member"));
                    }
                    self.emit_expr(ctx, object)?;
                    ctx.emit(Op::GetMemberIgnore(name.clone()));
                    Ok(())
                }
                Expr::Index { object, index } => {
                    if matches!(object.as_ref(), Expr::Super) {
                        return Err(CompileError::new(0, "cannot raw-access a super member"));
                    }
                    self.emit_expr(ctx, object)?;
                    self.emit_expr(ctx, index)?;
                    ctx.emit(Op::GetIndexIgnore);
                    Ok(())
                }
                Expr::Ident(name) => {
                    if let Some(slot) = ctx.slot(name) {
                        ctx.emit(Op::LoadLocal(slot));
                    } else {
                        ctx.emit(Op::GetThisMemberIgnore(name.clone()));
                    }
                    Ok(())
                }
                Expr::InContextOf { callee, context } => {
                    // `&(prop incontextof obj)`: the ignore-prop read applies to
                    // the callee (an accessor yields its property object instead
                    // of invoking it), then its context is rebound (reference
                    // T_INCONTEXTOF passes `param` to the callee codegen).
                    let wrapped = Expr::IgnoreProp(callee.clone());
                    self.emit_expr(ctx, &wrapped)?;
                    self.emit_expr(ctx, context)?;
                    ctx.emit(Op::InContextOf);
                    Ok(())
                }
                other => self.emit_expr(ctx, other),
            },
            Expr::PropAccess(inner) => {
                self.emit_expr(ctx, inner)?;
                ctx.emit(Op::DefaultPropGet);
                Ok(())
            }
            Expr::Expand(_) => Err(CompileError::new(
                0,
                "argument expansion '*' is only valid in call arguments",
            )),
            Expr::InContextOf { callee, context } => {
                self.emit_expr(ctx, callee)?;
                self.emit_expr(ctx, context)?;
                ctx.emit(Op::InContextOf);
                Ok(())
            }
            Expr::Swap { left, right } => {
                let tl = ctx.temp();
                let tr = ctx.temp();
                self.emit_expr(ctx, left)?;
                ctx.emit(Op::StoreLocal(tl));
                ctx.emit(Op::Pop);
                self.emit_expr(ctx, right)?;
                ctx.emit(Op::StoreLocal(tr));
                ctx.emit(Op::Pop);
                self.emit_store_lvalue(ctx, left, tr)?;
                ctx.emit(Op::Pop);
                self.emit_store_lvalue(ctx, right, tl)?;
                ctx.emit(Op::Pop);
                ctx.emit(Op::ConstVoid);
                Ok(())
            }
            Expr::Update { inc, prefix, target } => {
                let bin = if *inc { BinOp::Add } else { BinOp::Sub };
                match target.as_ref() {
                    Expr::PropAccess(inner) => {
                        let wrapped = Expr::Update {
                            inc: *inc,
                            prefix: *prefix,
                            target: inner.clone(),
                        };
                        self.emit_expr(ctx, &wrapped)
                    }
                    Expr::IgnoreProp(_) => Err(CompileError::new(0, "invalid update target")),
                    Expr::Ident(name) => {
                        if *prefix {
                            self.emit_load_name(ctx, name);
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            self.emit_store_name(ctx, name);
                        } else {
                            let t = ctx.temp();
                            self.emit_load_name(ctx, name);
                            ctx.emit(Op::StoreLocal(t));
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(t));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            self.emit_store_name(ctx, name);
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(t));
                        }
                        Ok(())
                    }
                    Expr::Member { object, name } if matches!(object.as_ref(), Expr::Super) => {
                        self.emit_super_update(ctx, &Expr::Str(name.clone()), *inc, *prefix)
                    }
                    Expr::Index { object, index } if matches!(object.as_ref(), Expr::Super) => {
                        self.emit_super_update(ctx, index, *inc, *prefix)
                    }
                    Expr::Member { object, name } => {
                        let t = ctx.temp();
                        self.emit_expr(ctx, object)?;
                        ctx.emit(Op::StoreLocal(t));
                        ctx.emit(Op::Pop);
                        if *prefix {
                            ctx.emit(Op::LoadLocal(t));
                            ctx.emit(Op::LoadLocal(t));
                            ctx.emit(Op::GetMember(name.clone()));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetMember(name.clone()));
                        } else {
                            let old = ctx.temp();
                            ctx.emit(Op::LoadLocal(t));
                            ctx.emit(Op::GetMember(name.clone()));
                            ctx.emit(Op::StoreLocal(old));
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(t));
                            ctx.emit(Op::LoadLocal(old));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetMember(name.clone()));
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(old));
                        }
                        Ok(())
                    }
                    Expr::WithMember(name) => {
                        let old = ctx.temp();
                        self.emit_with_object(ctx)?;
                        ctx.emit(Op::GetMember(name.clone()));
                        ctx.emit(Op::StoreLocal(old));
                        ctx.emit(Op::Pop);
                        if *prefix {
                            self.emit_with_object(ctx)?;
                            ctx.emit(Op::LoadLocal(old));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetMember(name.clone()));
                        } else {
                            self.emit_with_object(ctx)?;
                            ctx.emit(Op::LoadLocal(old));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetMember(name.clone()));
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(old));
                        }
                        Ok(())
                    }
                    Expr::Index { object, index } => {
                        let t0 = ctx.temp();
                        let t1 = ctx.temp();
                        self.emit_expr(ctx, object)?;
                        ctx.emit(Op::StoreLocal(t0));
                        ctx.emit(Op::Pop);
                        self.emit_expr(ctx, index)?;
                        ctx.emit(Op::StoreLocal(t1));
                        ctx.emit(Op::Pop);
                        if *prefix {
                            ctx.emit(Op::LoadLocal(t0));
                            ctx.emit(Op::LoadLocal(t1));
                            ctx.emit(Op::LoadLocal(t0));
                            ctx.emit(Op::LoadLocal(t1));
                            ctx.emit(Op::GetIndex);
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetIndex);
                        } else {
                            let old = ctx.temp();
                            ctx.emit(Op::LoadLocal(t0));
                            ctx.emit(Op::LoadLocal(t1));
                            ctx.emit(Op::GetIndex);
                            ctx.emit(Op::StoreLocal(old));
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(t0));
                            ctx.emit(Op::LoadLocal(t1));
                            ctx.emit(Op::LoadLocal(old));
                            ctx.emit(Op::ConstInt(1));
                            ctx.emit(Op::Binary(bin));
                            ctx.emit(Op::SetIndex);
                            ctx.emit(Op::Pop);
                            ctx.emit(Op::LoadLocal(old));
                        }
                        Ok(())
                    }
                    _ => Err(CompileError::new(0, "invalid update target")),
                }
            }
            Expr::Member { object, name } => {
                if matches!(object.as_ref(), Expr::Super) {
                    ctx.emit(Op::ConstStr(Rc::from(name.as_str())));
                    ctx.emit(Op::GetSuperMember);
                    return Ok(());
                }
                self.emit_expr(ctx, object)?;
                ctx.emit(Op::GetMember(name.clone()));
                Ok(())
            }
            Expr::Index { object, index } => {
                if matches!(object.as_ref(), Expr::Super) {
                    self.emit_expr(ctx, index)?;
                    ctx.emit(Op::GetSuperMember);
                    return Ok(());
                }
                self.emit_expr(ctx, object)?;
                self.emit_expr(ctx, index)?;
                ctx.emit(Op::GetIndex);
                Ok(())
            }
            Expr::Call { callee, args } => self.emit_call(ctx, callee, args, false),
            Expr::New { callee, args } => {
                self.emit_expr(ctx, callee)?;
                let argc = self.emit_call_args(ctx, args)?;
                ctx.emit(Op::New(argc));
                Ok(())
            }
            Expr::FuncExpr {
                name,
                params,
                unnamed_rest,
                body,
            } => {
                let idx = self.compile_function(
                    name.as_deref().unwrap_or("<anonymous>"),
                    params.clone(),
                    *unnamed_rest,
                    body,
                    false,
                )?;
                ctx.emit(Op::MakeClosure(idx));
                Ok(())
            }
        }
    }

    fn emit_super_update(
        &mut self,
        ctx: &mut FnCtx,
        key: &Expr,
        inc: bool,
        prefix: bool,
    ) -> Result<(), CompileError> {
        let bin = if inc { BinOp::Add } else { BinOp::Sub };
        let kt = ctx.temp();
        self.emit_expr(ctx, key)?;
        ctx.emit(Op::StoreLocal(kt));
        ctx.emit(Op::Pop);
        ctx.emit(Op::LoadLocal(kt));
        ctx.emit(Op::GetSuperMember);
        if prefix {
            ctx.emit(Op::ConstInt(1));
            ctx.emit(Op::Binary(bin));
            let nv = ctx.temp();
            ctx.emit(Op::StoreLocal(nv));
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(kt));
            ctx.emit(Op::LoadLocal(nv));
            ctx.emit(Op::SetSuperMember);
        } else {
            let old = ctx.temp();
            ctx.emit(Op::StoreLocal(old));
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(old));
            ctx.emit(Op::ConstInt(1));
            ctx.emit(Op::Binary(bin));
            let nv = ctx.temp();
            ctx.emit(Op::StoreLocal(nv));
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(kt));
            ctx.emit(Op::LoadLocal(nv));
            ctx.emit(Op::SetSuperMember);
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(old));
        }
        Ok(())
    }

    fn emit_super_assign(
        &mut self,
        ctx: &mut FnCtx,
        key: &Expr,
        op: Option<BinOp>,
        value: &Expr,
    ) -> Result<(), CompileError> {
        if let Some(op) = op {
            let kt = ctx.temp();
            self.emit_expr(ctx, key)?;
            ctx.emit(Op::StoreLocal(kt));
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(kt));
            ctx.emit(Op::GetSuperMember);
            self.emit_expr(ctx, value)?;
            ctx.emit(Op::Binary(op));
            let nv = ctx.temp();
            ctx.emit(Op::StoreLocal(nv));
            ctx.emit(Op::Pop);
            ctx.emit(Op::LoadLocal(kt));
            ctx.emit(Op::LoadLocal(nv));
            ctx.emit(Op::SetSuperMember);
        } else {
            self.emit_expr(ctx, key)?;
            self.emit_expr(ctx, value)?;
            ctx.emit(Op::SetSuperMember);
        }
        Ok(())
    }

    fn emit_store_lvalue(
        &mut self,
        ctx: &mut FnCtx,
        target: &Expr,
        src: u32,
    ) -> Result<(), CompileError> {
        match target {
            Expr::Ident(name) => {
                ctx.emit(Op::LoadLocal(src));
                self.emit_store_name(ctx, name);
                Ok(())
            }
            Expr::WithMember(name) => {
                self.emit_with_object(ctx)?;
                ctx.emit(Op::LoadLocal(src));
                ctx.emit(Op::SetMember(name.clone()));
                Ok(())
            }
            Expr::Member { object, name } => {
                if matches!(object.as_ref(), Expr::Super) {
                    ctx.emit(Op::ConstStr(Rc::from(name.as_str())));
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::SetSuperMember);
                    return Ok(());
                }
                self.emit_expr(ctx, object)?;
                ctx.emit(Op::LoadLocal(src));
                ctx.emit(Op::SetMember(name.clone()));
                Ok(())
            }
            Expr::Index { object, index } => {
                if matches!(object.as_ref(), Expr::Super) {
                    self.emit_expr(ctx, index)?;
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::SetSuperMember);
                    return Ok(());
                }
                self.emit_expr(ctx, object)?;
                self.emit_expr(ctx, index)?;
                ctx.emit(Op::LoadLocal(src));
                ctx.emit(Op::SetIndex);
                Ok(())
            }
            Expr::PropAccess(inner) => {
                self.emit_expr(ctx, inner)?;
                ctx.emit(Op::LoadLocal(src));
                ctx.emit(Op::DefaultPropSet);
                Ok(())
            }
            Expr::IgnoreProp(inner) => match inner.as_ref() {
                Expr::WithMember(name) => {
                    self.emit_with_object(ctx)?;
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::SetMemberIgnore(name.clone()));
                    Ok(())
                }
                Expr::Member { object, name } => {
                    self.emit_expr(ctx, object)?;
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::SetMemberIgnore(name.clone()));
                    Ok(())
                }
                Expr::Index { object, index } => {
                    self.emit_expr(ctx, object)?;
                    self.emit_expr(ctx, index)?;
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::SetIndexIgnore);
                    Ok(())
                }
                Expr::Ident(name) => {
                    ctx.emit(Op::LoadLocal(src));
                    ctx.emit(Op::StoreThisMemberIgnore(name.clone()));
                    Ok(())
                }
                _ => Err(CompileError::new(0, "invalid swap target")),
            },
            _ => Err(CompileError::new(0, "invalid swap target")),
        }
    }

    fn emit_delete(&mut self, ctx: &mut FnCtx, target: &Expr) -> Result<(), CompileError> {
        match target {
            Expr::Ident(name) => {
                if ctx.delete_local(name) {
                    // Deleting a local removes the innermost namespace binding
                    // at compile time (reference Namespace.Remove).
                    ctx.emit(Op::ConstInt(1));
                } else {
                    ctx.emit(Op::DeleteThisMember(name.clone()));
                }
                Ok(())
            }
            Expr::Member { object, name } => {
                if matches!(object.as_ref(), Expr::Super) {
                    return Err(CompileError::new(0, "cannot delete a super member"));
                }
                self.emit_expr(ctx, object)?;
                ctx.emit(Op::DeleteMember(name.clone()));
                Ok(())
            }
            Expr::IgnoreProp(inner) | Expr::PropAccess(inner) => self.emit_delete(ctx, inner),
            Expr::Index { object, index } => {
                if matches!(object.as_ref(), Expr::Super) {
                    return Err(CompileError::new(0, "cannot delete a super member"));
                }
                self.emit_expr(ctx, object)?;
                self.emit_expr(ctx, index)?;
                ctx.emit(Op::DeleteIndex);
                Ok(())
            }
            _ => Err(CompileError::new(0, "invalid delete target")),
        }
    }

    /// `&obj.member = value` / `&obj[idx] = value` / `&ident = value`:
    /// raw write bypassing property accessors (`TJS_IGNOREPROP`).
    fn emit_assign_ignore(
        &mut self,
        ctx: &mut FnCtx,
        target: &Expr,
        value: &Expr,
    ) -> Result<(), CompileError> {
        match target {
            Expr::WithMember(name) => {
                self.emit_with_object(ctx)?;
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::SetMemberIgnore(name.clone()));
            }
            Expr::Ident(name) => {
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::StoreThisMemberIgnore(name.clone()));
            }
            Expr::Member { object, name } => {
                self.emit_expr(ctx, object)?;
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::SetMemberIgnore(name.clone()));
            }
            Expr::Index { object, index } => {
                self.emit_expr(ctx, object)?;
                self.emit_expr(ctx, index)?;
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::SetIndexIgnore);
            }
            Expr::IgnoreProp(inner) => return self.emit_assign_ignore(ctx, inner, value),
            other => return self.emit_assign(ctx, None, other, value),
        }
        Ok(())
    }

    fn emit_assign(
        &mut self,
        ctx: &mut FnCtx,
        op: Option<BinOp>,
        target: &Expr,
        value: &Expr,
    ) -> Result<(), CompileError> {
        match target {
            Expr::IgnoreProp(inner) => {
                if op.is_some() {
                    return Err(CompileError::new(0, "cannot modify LHS"));
                }
                self.emit_assign_ignore(ctx, inner, value)
            }
            Expr::PropAccess(inner) => {
                if let Some(op) = op {
                    let pt = ctx.temp();
                    self.emit_expr(ctx, inner)?;
                    ctx.emit(Op::StoreLocal(pt));
                    ctx.emit(Op::Pop);
                    ctx.emit(Op::LoadLocal(pt));
                    ctx.emit(Op::DefaultPropGet);
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::Binary(op));
                    let vt = ctx.temp();
                    ctx.emit(Op::StoreLocal(vt));
                    ctx.emit(Op::Pop);
                    ctx.emit(Op::LoadLocal(pt));
                    ctx.emit(Op::LoadLocal(vt));
                    ctx.emit(Op::DefaultPropSet);
                } else {
                    self.emit_expr(ctx, inner)?;
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::DefaultPropSet);
                }
                Ok(())
            }
            Expr::WithMember(name) => {
                if let Some(op) = op {
                    self.emit_with_object(ctx)?;
                    self.emit_with_object(ctx)?;
                    ctx.emit(Op::GetMember(name.clone()));
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::Binary(op));
                    ctx.emit(Op::SetMember(name.clone()));
                } else {
                    self.emit_with_object(ctx)?;
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::SetMember(name.clone()));
                }
                Ok(())
            }
            Expr::Ident(name) => {
                if let Some(op) = op {
                    self.emit_load_name(ctx, name);
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::Binary(op));
                } else {
                    self.emit_expr(ctx, value)?;
                }
                self.emit_store_name(ctx, name);
                Ok(())
            }
            Expr::Member { object, name } => {
                if matches!(object.as_ref(), Expr::Super) {
                    return self.emit_super_assign(ctx, &Expr::Str(name.clone()), op, value);
                }
                if let Some(op) = op {
                    let t = ctx.temp();
                    self.emit_expr(ctx, object)?;
                    ctx.emit(Op::StoreLocal(t));
                    ctx.emit(Op::Pop);
                    ctx.emit(Op::LoadLocal(t));
                    ctx.emit(Op::LoadLocal(t));
                    ctx.emit(Op::GetMember(name.clone()));
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::Binary(op));
                    ctx.emit(Op::SetMember(name.clone()));
                } else {
                    self.emit_expr(ctx, object)?;
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::SetMember(name.clone()));
                }
                Ok(())
            }
            // T_INLINEARRAY / T_INLINEDIC on the LHS of an assignment are not
            // rejected by the original compiler: the literal is evaluated for
            // side effects and discarded, and the expression yields the RHS.
            Expr::Array(_) | Expr::Object(_) => {
                let t = ctx.temp();
                self.emit_expr(ctx, value)?;
                ctx.emit(Op::StoreLocal(t));
                ctx.emit(Op::Pop);
                self.emit_expr(ctx, target)?;
                ctx.emit(Op::Pop);
                ctx.emit(Op::LoadLocal(t));
                Ok(())
            }
            Expr::Index { object, index } => {
                if matches!(object.as_ref(), Expr::Super) {
                    return self.emit_super_assign(ctx, index, op, value);
                }
                if let Some(op) = op {
                    let t0 = ctx.temp();
                    let t1 = ctx.temp();
                    self.emit_expr(ctx, object)?;
                    ctx.emit(Op::StoreLocal(t0));
                    ctx.emit(Op::Pop);
                    self.emit_expr(ctx, index)?;
                    ctx.emit(Op::StoreLocal(t1));
                    ctx.emit(Op::Pop);
                    ctx.emit(Op::LoadLocal(t0));
                    ctx.emit(Op::LoadLocal(t1));
                    ctx.emit(Op::LoadLocal(t0));
                    ctx.emit(Op::LoadLocal(t1));
                    ctx.emit(Op::GetIndex);
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::Binary(op));
                    ctx.emit(Op::SetIndex);
                } else {
                    self.emit_expr(ctx, object)?;
                    self.emit_expr(ctx, index)?;
                    self.emit_expr(ctx, value)?;
                    ctx.emit(Op::SetIndex);
                }
                Ok(())
            }
            _ => Err(CompileError::new(0, "invalid assignment target")),
        }
    }
}

#[cfg(test)]
mod tmp_compile_dump {
    use super::*;
    #[test]
    fn tmp_dump_quickpanel_methods() {
        let Ok(path) = std::env::var("KRKR_RS_COMPILE_FILE") else {
            return;
        };
        let src = std::fs::read_to_string(&path).unwrap();
        let program = compile(&src).unwrap();
        for (i, c) in program.classes.iter().enumerate() {
            println!("class#{} {} fields={:?}", i, c.name, c.fields);
            let methods: Vec<String> = c.methods.iter().map(|(n, _)| n.clone()).collect();
            println!("  methods={:?}", methods);
            if let Some(ctor) = c.ctor {
                let f = program.function(ctor).unwrap();
                println!("  ctor={} code_len={}", f.name, f.reg.code.len());
            }
        }
    }
}
