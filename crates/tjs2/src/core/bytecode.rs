//! Bytecode representation produced by the compiler and consumed by the VM.
//!
//! The stack machine is intentionally simple: values are pushed and popped on
//! an explicit `Vec<Value>` stack, control flow is absolute instruction
//! indices, and exceptions are handled through per-function `TryHandler`
//! ranges. Try/catch is explicit bytecode (PushTry/PopTry/Throw) so the VM
//! never relies on host-language unwinding.

use std::collections::HashMap;
use std::rc::Rc;

use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    TypeOf,
    /// `typeof member` — missing members yield `"undefined"` (original
    /// VM_TYPEOFD / VM_TYPEOFI behavior).
    TypeOfOrUndefined,
    /// `#expr` — character code of the first character of a string.
    CharCode,
    /// `$expr` — single-character string from a character code.
    CharFrom,
    /// Unary `+`: TJS2 number conversion (`VM_NUM`): strings convert to
    /// integer when possible, otherwise real; void becomes 0.
    ToNumber,
    /// `int expr` / `(int) expr`.
    ToInt,
    /// `real expr` / `(real) expr`.
    ToReal,
    /// `string expr` / `(string) expr`.
    ToString,
    /// `octet expr` / `(octet) expr`.
    ToOctet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Idiv,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Ushr,
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,
    InstanceOf,
    /// Logical AND producing a boolean (\`&&=\`).
    LAnd,
    /// Logical OR producing a boolean (\`||=\`).
    LOr,
}

/// Per-argument encoding for calls that contain `expr *` or `*` expansion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallArgKind {
    /// A value pushed on the operand stack.
    Value,
    /// A value pushed on the stack whose array elements are expanded.
    ExpandArray,
    /// Expand the current frame's unnamed rest arguments.
    ExpandUnnamed,
}

/// Argument count encoding for call instructions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Argc {
    /// The caller pushed this many arguments on the stack.
    Count(u32),
    /// `...`: forward all arguments the current frame was invoked with.
    Omit,
    /// Arguments include expansion descriptors (original `-2` encoding).
    Args(Vec<CallArgKind>),
}

#[derive(Clone, Debug)]
pub enum Op {
    // ---- constants ---------------------------------------------------------
    ConstInt(i64),
    ConstReal(f64),
    ConstStr(Rc<str>),
    ConstOctet(Rc<[u8]>),
    ConstVoid,
    ConstNull,

    // ---- stack -------------------------------------------------------------
    Pop,
    Dup,
    /// Copy the `n`-th value from the top (0 = top) and push a copy.
    Pick(u16),

    // ---- variables ---------------------------------------------------------
    /// Push the value of a frame-local slot (parameters / `var` bindings).
    LoadLocal(u32),
    /// Store the top of stack into a frame-local slot, leaving the value.
    StoreLocal(u32),
    /// Read `this.<name>` (TJS2 resolves unresolved identifiers against `this`).
    LoadThisMember(String),
    /// Write `this.<name>` from the top of stack, leaving the value.
    StoreThisMember(String),
    LoadThis,
    /// Push the global object itself (reference `VM_GLOBAL`), independent of
    /// the current `this` (used by `.member` without `with` and literals).
    LoadGlobal,
    /// Push the current frame's `super` class object.
    LoadSuper,
    /// Read a member starting lookup at the current frame's `super` class,
    /// binding methods/getters to the current `this`. Pops the member name.
    GetSuperMember,
    /// Write a member reached from the current frame's `super` class, using
    /// the current `this` as receiver (`[name, value] -> [value]`).
    SetSuperMember,

    // ---- properties --------------------------------------------------------
    /// `[obj] -> [value]`
    GetMember(String),
    /// `[obj, value] -> [value]`
    SetMember(String),
    /// `[obj, index] -> [value]`
    GetIndex,
    /// `[obj, index, value] -> [value]`
    SetIndex,
    /// `[obj] -> [bool]`
    DeleteMember(String),
    /// `[obj, index] -> [bool]`
    DeleteIndex,
    /// Delete `this.<name>` (with this-proxy fallback to globals).
    DeleteThisMember(String),

    // ---- operators ---------------------------------------------------------
    Unary(UnOp),
    Binary(BinOp),
    /// `[obj] -> [bool]` — finalize and mark an object invalid.
    Invalidate,
    /// `[obj] -> [str]` — existence-aware `typeof obj.member` (returns
    /// `"undefined"` only when the member does not exist; an existing `void`
    /// member yields `"void"`).
    TypeOfMember(String),
    /// `[obj] -> [str]` — existence-aware `typeof this.member` with global
    /// fallback (for unresolved identifiers).
    TypeOfThisMember(String),
    /// `[obj, idx] -> [str]` — existence-aware `typeof obj[idx]`.
    TypeOfIndex,
    /// `[obj, value] -> [value]` — `&obj.member = value`: raw member write
    /// bypassing property accessors (`TJS_IGNOREPROP`).
    SetMemberIgnore(String),
    /// `[obj, idx, value] -> [value]` — `&obj[idx] = value` raw write.
    SetIndexIgnore,
    /// `[obj] -> [raw value]` — `&obj.member` raw read (returns a `Property`
    /// value for accessor slots instead of invoking them).
    GetMemberIgnore(String),
    /// `[obj, idx] -> [raw value]` — `&obj[idx]` raw read.
    GetIndexIgnore,
    /// `&ident` raw read through the this/global proxy.
    GetThisMemberIgnore(String),
    /// `&ident = value` raw write through the this/global proxy.
    StoreThisMemberIgnore(String),
    /// `[value] -> [property value]` — `*value`: default property get (`GETP`).
    DefaultPropGet,
    /// `[target, value] -> [value]` — `*target = value`: default property set
    /// (`SETP`).
    DefaultPropSet,
    /// `[obj] -> [bool]` — object validity check.
    IsValid,
    /// `[str] -> [value]` — postfix `!` eval producing a value (VM_EVAL).
    Eval,
    /// `[str] -> [void]` — postfix `!` eval for side effects only (VM_EEXP);
    /// the string is executed as a top-level script in the current `this`.
    EvalVoid,
    /// `[callee, context] -> [callee with this bound to context]`.
    InContextOf,
    /// Define a script property on the current `this` object.
    DefineProperty(String, Option<u32>, Option<u32>),

    // ---- control flow ------------------------------------------------------
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Call(Argc),
    CallMethod(String, Argc),
    /// Call a member name on the current `this` object with TJS2 this-proxy
    /// (`VM_CALLD` on `ra[-2]`) semantics: a missing member on `this` falls
    /// back to the global object.
    CallThisMethod(String, Argc),
    /// Call a method looked up on the frame's `super` class with `this` bound
    /// to the current frame's receiver (`[name, args...] -> result`).
    CallSuperMethod(Argc),
    /// Result-discarded variants of the call instructions above (reference
    /// `CALL`/`CALLD`/`CALLI` with destination register 0, i.e. a NULL result
    /// pointer). Native methods observe this through
    /// `Vm::native_result_discarded` (`Scripts.eval` compiles its source as a
    /// script instead of a `return` expression in that case).
    CallVoid(Argc),
    CallMethodVoid(String, Argc),
    CallThisMethodVoid(String, Argc),
    CallSuperMethodVoid(Argc),
    New(Argc),
    Return,
    Throw,
    PushTry(u32),
    PopTry,

    // ---- function / class literals ----------------------------------------
    MakeClosure(u32),
    MakeClass(u32),
    /// Create a class object without base classes (used by top-level class
    /// hoisting; `extends` bases are bound later by `BindClassBases` once the
    /// declaration statement is reached).
    MakeClassDeferred(u32),
    /// `[class, base...] -> [class]` — bind `extends` base classes to a class
    /// object created by `MakeClassDeferred`, updating `super` links of the
    /// already-created method closures.
    BindClassBases(u32),
}

/// A catch handler covering instruction range `[start, end)`.
///
/// When an exception is thrown at an instruction `pc` with `start <= pc < end`
/// and a matching handler is active on the frame's try stack, the VM pops that
/// handler, pushes the thrown value onto the operand stack and jumps to
/// `catch`.
#[derive(Clone, Debug)]
pub struct TryHandler {
    pub start: u32,
    pub end: u32,
    pub catch: u32,
}

/// Compact register-VM opcode. Instructions are fixed 12-byte words: the
/// interpreter reads all operands from the instruction itself instead of
/// chasing variable-length operand words in the bytecode stream.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegOp {
    Nop,
    /// a = dst, imm = const pool index
    LoadConst,
    /// a = dst, b = src (move, source cleared)
    Move,
    /// a = dst, b = src (copy/clone)
    Copy,
    /// a = reg (reset to void)
    Clear,
    LoadThis,
    LoadGlobal,
    LoadSuper,
    LoadThisMember,
    StoreThisMember,
    GetMember,
    SetMember,
    GetIndex,
    /// a = dst, b = obj, c = idx, imm = value register
    SetIndex,
    DeleteMember,
    DeleteIndex,
    DeleteThisMember,
    GetSuperMember,
    SetSuperMember,
    Unary,
    /// a = dst, b = lhs reg, c = RegOp discriminant of binary op, imm = const index
    BinConst,
    /// a = local reg (in-place), c = RegOp discriminant, imm = const index
    BinLocalConst,
    /// Fused obj.name = obj.name op const: a = dst, b = obj, imm = fused op index.
    MemberBinConst,
    /// Fused obj[idx] = obj[idx] op const: a = dst, b = obj, c = idx, imm = fused op index.
    IndexBinConst,
    /// Fused LoadThis + GetMember: a = dst, imm = name index.
    LoadThisGetMember,
    /// Fused this.name = this.name op rhs: a = dst, b = rhs reg, c = opcode, imm = name index.
    ThisMemberBinReg,
    /// Fused obj.name = lhs op rhs: a = dst, b = obj, imm = fused op index.
    BinarySetMember,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Idiv,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Ushr,
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,
    InstanceOf,
    LAnd,
    LOr,
    Invalidate,
    TypeOfMember,
    TypeOfThisMember,
    TypeOfIndex,
    SetMemberIgnore,
    SetIndexIgnore,
    GetMemberIgnore,
    GetIndexIgnore,
    GetThisMemberIgnore,
    StoreThisMemberIgnore,
    DefaultPropGet,
    DefaultPropSet,
    IsValid,
    Eval,
    EvalVoid,
    InContextOf,
    DefineProperty,
    Jump,
    JumpIfFalse,
    JumpIfTrue,
    /// Fused compare + conditional branch against a constant:
    /// a = lhs reg, b = binary RegOp discriminant, c = const index, imm = target.
    JumpIfFalseBinConst,
    JumpIfTrueBinConst,
    /// Fused compare + conditional branch between two registers:
    /// a = lhs reg, b = rhs reg, c = binary RegOp discriminant, imm = target.
    JumpIfFalseBinReg,
    JumpIfTrueBinReg,
    Call,
    CallOmit,
    CallArgs,
    CallVoid,
    CallVoidOmit,
    CallVoidArgs,
    CallMethod,
    CallMethodOmit,
    CallMethodArgs,
    CallMethodVoid,
    CallMethodVoidOmit,
    CallMethodVoidArgs,
    CallThisMethod,
    CallThisMethodOmit,
    CallThisMethodArgs,
    CallThisMethodVoid,
    CallThisMethodVoidOmit,
    CallThisMethodVoidArgs,
    CallSuperMethod,
    CallSuperMethodOmit,
    CallSuperMethodArgs,
    CallSuperMethodVoid,
    CallSuperMethodVoidOmit,
    CallSuperMethodVoidArgs,
    New,
    NewOmit,
    NewArgs,
    Return,
    ReturnVoid,
    Throw,
    PushTry,
    PopTry,
    MakeClosure,
    MakeClass,
    MakeClassDeferred,
    BindClassBases,
}

/// One fixed-size register-VM instruction (12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Instr {
    pub op: RegOp,
    pub a: u16,
    pub b: u16,
    pub c: u16,
    pub imm: u32,
}

impl Instr {
    #[inline(always)]
    pub fn new(op: RegOp, a: u16, b: u16, c: u16, imm: u32) -> Self {
        Instr { op, a, b, c, imm }
    }
}

/// Argument descriptor for calls with expansion (expr * / * forwarding).
#[derive(Clone, Debug)]
pub struct CallSpec {
    /// Property name index for method calls with expanded arguments.
    pub name_idx: u32,
    pub kinds: Vec<CallArgKind>,
}

/// DefineProperty payload.
#[derive(Clone, Debug)]
pub struct PropDef {
    pub name: Rc<str>,
    pub getter: Option<u32>,
    pub setter: Option<u32>,
}

/// Side-table entry for fused member/index binary-constant operations.
#[derive(Clone, Debug)]
pub struct FusedMemberOp {
    pub name_idx: u32,
    pub const_idx: u32,
    pub op_code: u16,
    pub lhs_reg: u16,
    pub rhs_reg: u16,
}

/// Register-VM code and constant pools of one function.
#[derive(Clone, Debug, Default)]
pub struct RegCode {
    pub code: Vec<Instr>,
    pub consts: Vec<Value>,
    pub names: Vec<Rc<str>>,
    pub call_specs: Vec<CallSpec>,
    pub prop_defs: Vec<PropDef>,
    pub fused_ops: Vec<FusedMemberOp>,
    /// Catch destination register for each try handler.
    pub catch_regs: Vec<u16>,
    pub max_regs: u16,
    /// True when the function body can observe its complete incoming argument
    /// list (... forwarding / * rest / collapse parameter).
    pub uses_full_args: bool,
}

#[derive(Clone, Debug)]
pub struct FunctionProto {
    pub name: String,
    pub params: Vec<String>,
    /// Slot of a `name *` collapse parameter (receives remaining args as an
    /// array).
    pub collapse_param: Option<u32>,
    /// Base index for unnamed `*` rest arguments (`function f(a, *)` → 1).
    pub unnamed_rest_base: u32,
    /// Number of frame-local slots (parameters occupy the first `params.len()`
    /// slots; remaining slots hold `var` bindings, catch bindings and compiler
    /// temporaries).
    pub local_count: u32,
    pub reg: RegCode,
    pub handlers: Vec<TryHandler>,
    /// Out-argument writeback information for call instructions: call pc →
    /// list of (argument index, caller local slot). Mirrors the reference
    /// compiler passing local-variable registers directly as `param[i]`, so
    /// native methods that write through `param` update caller locals.
    pub out_calls: HashMap<u32, Vec<(u32, u32)>>,
    /// Nested named function declarations inside this function, installed as
    /// properties on the function object (reference parser registers them on
    /// the parent code context via `Parent->Properties / PropSet`).
    pub nested_decls: Vec<(String, u32)>,
    /// `property` declarations inside this function body, registered on the
    /// function's own context object at closure creation (reference
    /// `RegisterFunction` `Parent->PropSet` for `ctProperty`)).
    pub nested_props: Vec<PropertyTemplate>,
}

impl FunctionProto {
    pub fn new(name: impl Into<String>, params: Vec<String>, reg: RegCode) -> Self {
        let local_count = params.len() as u32;
        FunctionProto {
            name: name.into(),
            params,
            collapse_param: None,
            unnamed_rest_base: 0,
            local_count,
            reg,
            handlers: Vec::new(),
            out_calls: HashMap::new(),
            nested_decls: Vec::new(),
            nested_props: Vec::new(),
        }
    }
}

/// One `property` declaration inside a class template.
#[derive(Clone, Debug)]
pub struct PropertyTemplate {
    pub name: String,
    /// Function proto index of the getter, if any.
    pub getter: Option<u32>,
    /// Function proto index of the setter, if any.
    pub setter: Option<u32>,
}

/// Compile-time description of a `class` declaration. At runtime `MakeClass`
/// turns this into closures bound to the defining scope.
#[derive(Clone, Debug)]
pub struct ClassTemplate {
    pub name: String,
    /// Number of base expressions left on the stack for `MakeClass`.
    pub base_count: u32,
    /// Function proto returning an Array of `extends` base objects, evaluated
    /// lazily at instantiation like the reference class context.
    pub base_init: Option<u32>,
    /// Instance field names, initialised to `void` on construction.
    pub fields: Vec<String>,
    /// Non-constructor methods: `(name, function proto index)`.
    pub methods: Vec<(String, u32)>,
    /// Script properties with getter/setter function proto indices.
    pub properties: Vec<PropertyTemplate>,
    /// Class initialiser: field initialisers and class-body statements, run
    /// base-first on each new instance before the constructor body.
    pub init: Option<u32>,
    /// Constructor body (no field initialisers). Always present.
    pub ctor: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub functions: Vec<Rc<FunctionProto>>,
    pub classes: Vec<ClassTemplate>,
    /// Index into `functions` of the top-level script body.
    pub entry: u32,
}

impl Program {
    pub fn function(&self, index: u32) -> Option<Rc<FunctionProto>> {
        self.functions.get(index as usize).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_instruction_is_compact() {
        // The old stack bytecode Op was 56 bytes; register instructions are
        // fixed 12-byte words.
        assert_eq!(std::mem::size_of::<Instr>(), 12);
        assert_eq!(std::mem::size_of::<Value>(), 24);
    }
}
