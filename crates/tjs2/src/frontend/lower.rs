//! Lowering from the compiler's stack bytecode (Op) to the compact register
//! bytecode executed by the register VM.
//!
//! The translation is a static stack-slot-to-register mapping: locals occupy
//! registers 0..local_count and operand stack slot N maps to register
//! local_count + N. Control-flow dataflow computes the stack depth at every
//! instruction; exception handlers receive the caught value in the register
//! corresponding to their installation depth + 1.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::bytecode::{
    Argc, BinOp, CallArgKind, CallSpec, ClassTemplate, FusedMemberOp, Instr, Op, PropDef,
    RegCode, RegOp, TryHandler, UnOp,
};
use crate::value::Value;
use crate::CompileError;

pub struct LowerInput<'a> {
    pub local_count: u32,
    pub collapse_param: Option<u32>,
    pub unnamed_rest_base: u32,
    pub code: &'a [Op],
    pub handlers: &'a [TryHandler],
    pub out_calls: &'a HashMap<u32, Vec<(u32, u32)>>,
    pub classes: &'a [ClassTemplate],
}

pub struct Lowered {
    pub reg: RegCode,
    pub handlers: Vec<TryHandler>,
    pub out_calls: HashMap<u32, Vec<(u32, u32)>>,
}

fn err(msg: impl Into<String>) -> CompileError {
    CompileError::new(0, msg.into())
}

fn argc_stack_count(argc: &Argc) -> u32 {
    match argc {
        Argc::Count(n) => *n,
        Argc::Omit => 0,
        Argc::Args(kinds) => kinds
            .iter()
            .filter(|k| !matches!(k, CallArgKind::ExpandUnnamed))
            .count() as u32,
    }
}

/// (pops, pushes) for a non-branching instruction.
fn stack_effect(op: &Op, classes: &[ClassTemplate]) -> Result<(i32, i32), CompileError> {
    let eff = match op {
        Op::ConstInt(_)
        | Op::ConstReal(_)
        | Op::ConstStr(_)
        | Op::ConstOctet(_)
        | Op::ConstVoid
        | Op::ConstNull
        | Op::LoadLocal(_)
        | Op::LoadThisMember(_)
        | Op::LoadThis
        | Op::LoadGlobal
        | Op::LoadSuper
        | Op::MakeClosure(_)
        | Op::MakeClassDeferred(_)
        | Op::DeleteThisMember(_)
        | Op::TypeOfThisMember(_)
        | Op::GetThisMemberIgnore(_) => (0, 1),
        Op::Pop => (1, 0),
        Op::Dup => (0, 1),
        Op::Pick(_) => (0, 1),
        Op::StoreLocal(_)
        | Op::StoreThisMember(_)
        | Op::StoreThisMemberIgnore(_)
        | Op::DefineProperty(_, _, _)
        | Op::PushTry(_)
        | Op::PopTry => (0, 0),
        Op::GetSuperMember
        | Op::GetMember(_)
        | Op::GetMemberIgnore(_)
        | Op::DeleteMember(_)
        | Op::Unary(_)
        | Op::Invalidate
        | Op::TypeOfMember(_)
        | Op::DefaultPropGet
        | Op::IsValid
        | Op::Eval
        | Op::EvalVoid => (1, 1),
        Op::SetSuperMember
        | Op::SetMember(_)
        | Op::SetMemberIgnore(_)
        | Op::DefaultPropSet => (2, 1),
        Op::GetIndex
        | Op::DeleteIndex
        | Op::TypeOfIndex
        | Op::GetIndexIgnore
        | Op::InContextOf
        | Op::Binary(_) => (2, 1),
        Op::SetIndex | Op::SetIndexIgnore => (3, 1),
        Op::JumpIfFalse(_) | Op::JumpIfTrue(_) => (1, 0),
        Op::Jump(_) => (0, 0),
        Op::Return => (1, 0),
        Op::Throw => (1, 0),
        Op::Call(argc) | Op::New(argc) => match argc {
            Argc::Count(n) => (1 + *n as i32, 1),
            Argc::Omit => (1, 1),
            Argc::Args(_) => (1 + argc_stack_count(argc) as i32, 1),
        },
        Op::CallVoid(argc) => match argc {
            Argc::Count(n) => (1 + *n as i32, 0),
            Argc::Omit => (1, 0),
            Argc::Args(_) => (1 + argc_stack_count(argc) as i32, 0),
        },
        Op::CallMethod(_, argc) | Op::CallSuperMethod(argc) => match argc {
            Argc::Count(n) => (1 + *n as i32, 1),
            Argc::Omit => (1, 1),
            Argc::Args(_) => (1 + argc_stack_count(argc) as i32, 1),
        },
        Op::CallMethodVoid(_, argc) | Op::CallSuperMethodVoid(argc) => match argc {
            Argc::Count(n) => (1 + *n as i32, 0),
            Argc::Omit => (1, 0),
            Argc::Args(_) => (1 + argc_stack_count(argc) as i32, 0),
        },
        Op::CallThisMethod(_, argc) => match argc {
            Argc::Count(n) => (*n as i32, 1),
            Argc::Omit => (0, 1),
            Argc::Args(_) => (argc_stack_count(argc) as i32, 1),
        },
        Op::CallThisMethodVoid(_, argc) => match argc {
            Argc::Count(n) => (*n as i32, 0),
            Argc::Omit => (0, 0),
            Argc::Args(_) => (argc_stack_count(argc) as i32, 0),
        },
        Op::MakeClass(idx) => {
            let tpl = classes
                .get(*idx as usize)
                .ok_or_else(|| err("internal error: bad class index"))?;
            (tpl.base_count as i32, 1)
        }
        Op::BindClassBases(count) => (*count as i32 + 1, 1),
    };
    Ok(eff)
}

fn binop_regop(b: BinOp) -> RegOp {
    match b {
        BinOp::Add => RegOp::Add,
        BinOp::Sub => RegOp::Sub,
        BinOp::Mul => RegOp::Mul,
        BinOp::Div => RegOp::Div,
        BinOp::Mod => RegOp::Mod,
        BinOp::Idiv => RegOp::Idiv,
        BinOp::BitAnd => RegOp::BitAnd,
        BinOp::BitOr => RegOp::BitOr,
        BinOp::BitXor => RegOp::BitXor,
        BinOp::Shl => RegOp::Shl,
        BinOp::Shr => RegOp::Shr,
        BinOp::Ushr => RegOp::Ushr,
        BinOp::Eq => RegOp::Eq,
        BinOp::Neq => RegOp::Neq,
        BinOp::StrictEq => RegOp::StrictEq,
        BinOp::StrictNeq => RegOp::StrictNeq,
        BinOp::Lt => RegOp::Lt,
        BinOp::Le => RegOp::Le,
        BinOp::Gt => RegOp::Gt,
        BinOp::Ge => RegOp::Ge,
        BinOp::InstanceOf => RegOp::InstanceOf,
        BinOp::LAnd => RegOp::LAnd,
        BinOp::LOr => RegOp::LOr,
    }
}

pub fn unop_code(u: UnOp) -> u32 {
    match u {
        UnOp::Neg => 0,
        UnOp::Not => 1,
        UnOp::BitNot => 2,
        UnOp::TypeOf => 3,
        UnOp::TypeOfOrUndefined => 4,
        UnOp::CharCode => 5,
        UnOp::CharFrom => 6,
        UnOp::ToNumber => 7,
        UnOp::ToInt => 8,
        UnOp::ToReal => 9,
        UnOp::ToString => 10,
        UnOp::ToOctet => 11,
    }
}

#[derive(PartialEq, Eq, Hash)]
enum ConstKey {
    Void,
    Null,
    Int(i64),
    Real(u64),
    Str(Rc<str>),
    Octet(Rc<[u8]>),
}

struct Builder<'a> {
    _marker: std::marker::PhantomData<&'a ()>,
    local_count: u16,
    out: Vec<Instr>,
    consts: Vec<Value>,
    const_map: HashMap<ConstKey, u32>,
    names: Vec<Rc<str>>,
    name_map: HashMap<Rc<str>, u32>,
    call_specs: Vec<CallSpec>,
    prop_defs: Vec<PropDef>,
    fused_ops: Vec<FusedMemberOp>,
    patches: Vec<(usize, u32)>,
}

impl<'a> Builder<'a> {
    fn slot(&self, stack_slot: i32) -> u16 {
        (self.local_count as i32 + stack_slot) as u16
    }

    fn r_at(&self, depth: i32, below_top: i32) -> u16 {
        self.slot(depth - 1 - below_top)
    }

    fn r_push(&self, depth: i32) -> u16 {
        self.slot(depth)
    }

    fn emit(&mut self, op: RegOp, a: u16, b: u16, c: u16, imm: u32) {
        self.out.push(Instr::new(op, a, b, c, imm));
    }

    fn intern_const(&mut self, key: ConstKey, value: Value) -> u32 {
        if let Some(&i) = self.const_map.get(&key) {
            return i;
        }
        let i = self.consts.len() as u32;
        self.consts.push(value);
        self.const_map.insert(key, i);
        i
    }

    fn const_int(&mut self, v: i64) -> u32 {
        self.intern_const(ConstKey::Int(v), Value::Integer(v))
    }

    fn const_real(&mut self, v: f64) -> u32 {
        self.intern_const(ConstKey::Real(v.to_bits()), Value::Real(v))
    }

    fn const_str(&mut self, s: &Rc<str>) -> u32 {
        self.intern_const(ConstKey::Str(s.clone()), Value::String(s.clone()))
    }

    fn const_octet(&mut self, b: &Rc<[u8]>) -> u32 {
        self.intern_const(ConstKey::Octet(b.clone()), Value::Octet(b.clone()))
    }

    fn intern_name(&mut self, name: &str) -> u32 {
        if let Some(&i) = self.name_map.get(name) {
            return i;
        }
        let rc: Rc<str> = Rc::from(name);
        let i = self.names.len() as u32;
        self.names.push(rc.clone());
        self.name_map.insert(rc, i);
        i
    }

    fn intern_spec(&mut self, name_idx: u32, kinds: &[CallArgKind]) -> u32 {
        let i = self.call_specs.len() as u32;
        self.call_specs.push(CallSpec {
            name_idx,
            kinds: kinds.to_vec(),
        });
        i
    }
}

struct InstrRw {
    reads: Vec<u16>,
    writes: Vec<u16>,
    reads_all: bool,
    is_copy: bool,
}

fn instr_rw(ins: &Instr) -> InstrRw {
    let mut r = InstrRw {
        reads: Vec::new(),
        writes: Vec::new(),
        reads_all: false,
        is_copy: false,
    };
    let a = ins.a;
    let b = ins.b;
    let c = ins.c;
    match ins.op {
        RegOp::Nop | RegOp::DefineProperty | RegOp::Jump | RegOp::PushTry | RegOp::PopTry
        | RegOp::ReturnVoid => {}
        RegOp::LoadConst
        | RegOp::Clear
        | RegOp::LoadThis
        | RegOp::LoadGlobal
        | RegOp::LoadSuper
        | RegOp::LoadThisMember
        | RegOp::DeleteThisMember
        | RegOp::TypeOfThisMember
        | RegOp::GetThisMemberIgnore
        | RegOp::MakeClosure
        | RegOp::MakeClassDeferred => r.writes.push(a),
        RegOp::Move => {
            r.reads.push(b);
            r.writes.push(a);
            r.writes.push(b);
        }
        RegOp::Copy => {
            r.reads.push(b);
            r.writes.push(a);
            r.is_copy = true;
        }
        RegOp::StoreThisMember
        | RegOp::StoreThisMemberIgnore
        | RegOp::JumpIfFalse
        | RegOp::JumpIfTrue
        | RegOp::JumpIfFalseBinConst
        | RegOp::JumpIfTrueBinConst
        | RegOp::Return
        | RegOp::Throw => r.reads.push(a),
        RegOp::JumpIfFalseBinReg | RegOp::JumpIfTrueBinReg => {
            r.reads.push(a);
            r.reads.push(b);
        }
        RegOp::GetMember
        | RegOp::DeleteMember
        | RegOp::GetSuperMember
        | RegOp::Unary
        | RegOp::BinConst
        | RegOp::Invalidate
        | RegOp::TypeOfMember
        | RegOp::GetMemberIgnore
        | RegOp::DefaultPropGet
        | RegOp::IsValid
        | RegOp::Eval
        | RegOp::EvalVoid
        | RegOp::MemberBinConst
        | RegOp::ThisMemberBinReg => {
            r.reads.push(b);
            r.writes.push(a);
        }
        RegOp::LoadThisGetMember => r.writes.push(a),
        RegOp::SetMember
        | RegOp::SetSuperMember
        | RegOp::SetMemberIgnore
        | RegOp::DefaultPropSet
        | RegOp::InContextOf => {
            r.reads.push(b);
            r.reads.push(c);
            r.writes.push(a);
        }
        RegOp::GetIndex
        | RegOp::DeleteIndex
        | RegOp::TypeOfIndex
        | RegOp::GetIndexIgnore
        | RegOp::IndexBinConst => {
            r.reads.push(b);
            r.reads.push(c);
            r.writes.push(a);
        }
        RegOp::SetIndex | RegOp::SetIndexIgnore => {
            r.reads.push(b);
            r.reads.push(c);
            r.reads.push(ins.imm as u16);
            r.writes.push(a);
        }
        RegOp::BinLocalConst => {
            r.reads.push(a);
            r.writes.push(a);
        }
        RegOp::Add
        | RegOp::Sub
        | RegOp::Mul
        | RegOp::Div
        | RegOp::Mod
        | RegOp::Idiv
        | RegOp::BitAnd
        | RegOp::BitOr
        | RegOp::BitXor
        | RegOp::Shl
        | RegOp::Shr
        | RegOp::Ushr
        | RegOp::Eq
        | RegOp::Neq
        | RegOp::StrictEq
        | RegOp::StrictNeq
        | RegOp::Lt
        | RegOp::Le
        | RegOp::Gt
        | RegOp::Ge
        | RegOp::InstanceOf
        | RegOp::LAnd
        | RegOp::LOr => {
            r.reads.push(b);
            r.reads.push(c);
            r.writes.push(a);
        }
        // Calls, construction and class binding touch contiguous register
        // windows and (for calls) may write caller locals via out-arguments:
        // treat them as opaque read/write barriers.
        _ => {
            r.reads_all = true;
        }
    }
    r
}

fn replace_read_operand(ins: &mut Instr, from: u16, to: u16) {
    if ins.b == from {
        ins.b = to;
    }
    if ins.c == from {
        ins.c = to;
    }
    if matches!(ins.op, RegOp::SetIndex | RegOp::SetIndexIgnore) && ins.imm as u16 == from {
        ins.imm = to as u32;
    }
    if matches!(
        ins.op,
        RegOp::JumpIfFalse
            | RegOp::JumpIfTrue
            | RegOp::Return
            | RegOp::Throw
            | RegOp::StoreThisMember
            | RegOp::StoreThisMemberIgnore
    ) && ins.a == from
    {
        ins.a = to;
    }
}

fn can_retarget_dst(op: RegOp) -> bool {
    matches!(
        op,
        RegOp::LoadConst
            | RegOp::Move
            | RegOp::Copy
            | RegOp::LoadThis
            | RegOp::LoadGlobal
            | RegOp::LoadSuper
            | RegOp::LoadThisMember
            | RegOp::DeleteThisMember
            | RegOp::GetSuperMember
            | RegOp::GetMember
            | RegOp::SetSuperMember
            | RegOp::SetMember
            | RegOp::GetIndex
            | RegOp::SetIndex
            | RegOp::DeleteMember
            | RegOp::DeleteIndex
            | RegOp::Unary
            | RegOp::BinConst
            | RegOp::Add
            | RegOp::Sub
            | RegOp::Mul
            | RegOp::Div
            | RegOp::Mod
            | RegOp::Idiv
            | RegOp::BitAnd
            | RegOp::BitOr
            | RegOp::BitXor
            | RegOp::Shl
            | RegOp::Shr
            | RegOp::Ushr
            | RegOp::Eq
            | RegOp::Neq
            | RegOp::StrictEq
            | RegOp::StrictNeq
            | RegOp::Lt
            | RegOp::Le
            | RegOp::Gt
            | RegOp::Ge
            | RegOp::InstanceOf
            | RegOp::LAnd
            | RegOp::LOr
            | RegOp::Invalidate
            | RegOp::TypeOfMember
            | RegOp::TypeOfThisMember
            | RegOp::TypeOfIndex
            | RegOp::SetMemberIgnore
            | RegOp::SetIndexIgnore
            | RegOp::GetMemberIgnore
            | RegOp::GetIndexIgnore
            | RegOp::GetThisMemberIgnore
            | RegOp::DefaultPropGet
            | RegOp::DefaultPropSet
            | RegOp::IsValid
            | RegOp::Eval
            | RegOp::EvalVoid
            | RegOp::InContextOf
            | RegOp::MakeClosure
            | RegOp::MakeClassDeferred
    )
}

fn is_binary_op(op: RegOp) -> bool {
    matches!(
        op,
        RegOp::Add
            | RegOp::Sub
            | RegOp::Mul
            | RegOp::Div
            | RegOp::Mod
            | RegOp::Idiv
            | RegOp::BitAnd
            | RegOp::BitOr
            | RegOp::BitXor
            | RegOp::Shl
            | RegOp::Shr
            | RegOp::Ushr
            | RegOp::Eq
            | RegOp::Neq
            | RegOp::StrictEq
            | RegOp::StrictNeq
            | RegOp::Lt
            | RegOp::Le
            | RegOp::Gt
            | RegOp::Ge
            | RegOp::InstanceOf
            | RegOp::LAnd
            | RegOp::LOr
    )
}

fn reg_dead_after(
    kept: &[(usize, Instr)],
    after_idx: usize,
    reg: u16,
    live_out: &[bool],
) -> bool {
    for (_, ins) in kept.iter().skip(after_idx + 1) {
        let rw = instr_rw(ins);
        if rw.reads_all {
            return false;
        }
        if rw.reads.iter().any(|r| *r == reg) {
            return false;
        }
        if rw.writes.iter().any(|w| *w == reg) {
            return true;
        }
    }
    live_out.get(reg as usize).copied().unwrap_or(true) == false
}

fn fuse_block(
    kept: &mut Vec<(usize, Instr)>,
    live_out: &[bool],
    fused_ops: &mut Vec<FusedMemberOp>,
) {
    let mut i = 0usize;
    while i < kept.len() {
        if i + 2 < kept.len() {
            let g = kept[i].1;
            let bc = kept[i + 1].1;
            let sm = kept[i + 2].1;
            if g.op == RegOp::GetMember
                && bc.op == RegOp::BinConst
                && sm.op == RegOp::SetMember
                && g.a == bc.a
                && bc.a == bc.b
                && sm.c == g.a
                && sm.b == g.b
                && sm.imm == g.imm
                && reg_dead_after(kept, i + 2, g.a, live_out)
            {
                let spec = fused_ops.len() as u32;
                fused_ops.push(FusedMemberOp {
                    name_idx: g.imm,
                    const_idx: bc.imm,
                    op_code: bc.c,
                    lhs_reg: 0,
                    rhs_reg: 0,
                });
                kept[i].1 = Instr::new(RegOp::MemberBinConst, sm.a, g.b, 0, spec);
                kept.remove(i + 2);
                kept.remove(i + 1);
                continue;
            }
        }
        if i + 2 < kept.len() {
            let g = kept[i].1;
            let bc = kept[i + 1].1;
            let si = kept[i + 2].1;
            if g.op == RegOp::GetIndex
                && bc.op == RegOp::BinConst
                && si.op == RegOp::SetIndex
                && g.a == bc.a
                && bc.a == bc.b
                && si.b == g.b
                && si.c == g.c
                && si.imm as u16 == g.a
                && reg_dead_after(kept, i + 2, g.a, live_out)
            {
                let spec = fused_ops.len() as u32;
                fused_ops.push(FusedMemberOp {
                    name_idx: u32::MAX,
                    const_idx: bc.imm,
                    op_code: bc.c,
                    lhs_reg: 0,
                    rhs_reg: 0,
                });
                kept[i].1 = Instr::new(RegOp::IndexBinConst, si.a, g.b, g.c, spec);
                kept.remove(i + 2);
                kept.remove(i + 1);
                continue;
            }
        }
        if i + 1 < kept.len() {
            let bin = kept[i].1;
            let sm = kept[i + 1].1;
            if is_binary_op(bin.op)
                && sm.op == RegOp::SetMember
                && sm.c == bin.a
                && reg_dead_after(kept, i + 1, bin.a, live_out)
            {
                let spec = fused_ops.len() as u32;
                fused_ops.push(FusedMemberOp {
                    name_idx: sm.imm,
                    const_idx: 0,
                    op_code: bin.op as u16,
                    lhs_reg: bin.b,
                    rhs_reg: bin.c,
                });
                kept[i].1 = Instr::new(RegOp::BinarySetMember, sm.a, sm.b, 0, spec);
                kept.remove(i + 1);
                continue;
            }
        }
        if i + 3 < kept.len() {
            let lt = kept[i].1;
            let gm = kept[i + 1].1;
            let op = kept[i + 2].1;
            let sm = kept[i + 3].1;
            if lt.op == RegOp::LoadThis
                && gm.op == RegOp::GetMember
                && is_binary_op(op.op)
                && sm.op == RegOp::SetMember
                && gm.b == lt.a
                && op.a == gm.a
                && sm.b == lt.a
                && sm.c == gm.a
                && sm.imm == gm.imm
                && reg_dead_after(kept, i + 3, lt.a, live_out)
                && reg_dead_after(kept, i + 3, gm.a, live_out)
            {
                let rhs = if op.b == gm.a {
                    Some(op.c)
                } else if op.c == gm.a {
                    Some(op.b)
                } else {
                    None
                };
                if let Some(rhs) = rhs {
                    kept[i].1 =
                        Instr::new(RegOp::ThisMemberBinReg, sm.a, rhs, op.op as u16, gm.imm);
                    kept.remove(i + 3);
                    kept.remove(i + 2);
                    kept.remove(i + 1);
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Intra-block copy propagation and dead-copy elimination with CFG liveness.
///
/// The stack-to-register lowering materializes every LoadLocal as a temp Copy.
/// This pass forwards local operands directly into consumers and removes the
/// now-dead copies. Calls and class-window instructions act as opaque
/// barriers; exception handler ranges contribute conservative edges.
fn optimize_copies(
    code: &mut Vec<Instr>,
    handlers: &mut [TryHandler],
    out_calls: &mut HashMap<u32, Vec<(u32, u32)>>,
    fused_ops: &mut Vec<FusedMemberOp>,
    local_count: u16,
    max_regs: u16,
) {
    let old_len = code.len();
    if old_len == 0 || max_regs == 0 {
        return;
    }
    let mr = max_regs as usize;
    let mut block_start = vec![false; old_len + 1];
    block_start[0] = true;
    for (i, ins) in code.iter().enumerate() {
        match ins.op {
            RegOp::Jump
            | RegOp::JumpIfFalse
            | RegOp::JumpIfTrue
            | RegOp::JumpIfFalseBinConst
            | RegOp::JumpIfTrueBinConst
            | RegOp::JumpIfFalseBinReg
            | RegOp::JumpIfTrueBinReg => {
                let t = ins.imm as usize;
                if t < old_len {
                    block_start[t] = true;
                }
                if i + 1 <= old_len {
                    block_start[i + 1] = true;
                }
            }
            RegOp::Return | RegOp::ReturnVoid | RegOp::Throw => {
                if i + 1 <= old_len {
                    block_start[i + 1] = true;
                }
            }
            _ => {}
        }
    }
    for h in handlers.iter() {
        for p in [h.start as usize, h.end as usize, h.catch as usize] {
            if p <= old_len {
                block_start[p] = true;
            }
        }
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut st = 0usize;
    while st < old_len {
        let mut en = st + 1;
        while en < old_len && !block_start[en] {
            en += 1;
        }
        ranges.push((st, en));
        st = en;
    }
    let nb = ranges.len();
    let mut pc_to_block = vec![0usize; old_len];
    for (bi, &(s, e)) in ranges.iter().enumerate() {
        for p in s..e {
            pc_to_block[p] = bi;
        }
    }

    // ---- forward copy propagation per block ----
    let mut blocks: Vec<Vec<Instr>> = Vec::with_capacity(nb);
    for &(s, e) in &ranges {
        let mut alias: Vec<Option<u16>> = vec![None; mr];
        let mut out = Vec::with_capacity(e - s);
        for idx in s..e {
            let mut ins = code[idx];
            let rw = instr_rw(&ins);
            if !rw.reads_all {
                let reads = rw.reads.clone();
                for r in reads {
                    if (r as usize) >= mr {
                        continue;
                    }
                    if let Some(src) = alias[r as usize] {
                        if ins.op == RegOp::BinLocalConst && ins.a == r {
                            continue;
                        }
                        replace_read_operand(&mut ins, r, src);
                    }
                }
            }
            if rw.reads_all {
                alias.fill(None);
            } else {
                for w in rw.writes.iter().copied() {
                    let wu = w as usize;
                    if wu >= mr {
                        continue;
                    }
                    alias[wu] = None;
                    for slot in alias.iter_mut() {
                        if *slot == Some(w) {
                            *slot = None;
                        }
                    }
                }
                if ins.op == RegOp::Copy {
                    let bi = ins.b as usize;
                    if bi < local_count as usize && ins.a != ins.b {
                        let ai = ins.a as usize;
                        if ai < mr {
                            alias[ai] = Some(ins.b);
                        }
                    }
                }
            }
            out.push(ins);
        }
        blocks.push(out);
    }

    // ---- control-flow graph (with conservative exception edges) ----
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); nb];
    for (bi, &(s, e)) in ranges.iter().enumerate() {
        if s >= e || blocks[bi].is_empty() {
            continue;
        }
        let last = *blocks[bi].last().unwrap();
        match last.op {
            RegOp::Jump => {
                let t = last.imm as usize;
                if t < old_len {
                    succs[bi].push(pc_to_block[t]);
                }
            }
            RegOp::JumpIfFalse
            | RegOp::JumpIfTrue
            | RegOp::JumpIfFalseBinConst
            | RegOp::JumpIfTrueBinConst
            | RegOp::JumpIfFalseBinReg
            | RegOp::JumpIfTrueBinReg => {
                let t = last.imm as usize;
                if t < old_len {
                    succs[bi].push(pc_to_block[t]);
                }
                if e < old_len {
                    succs[bi].push(pc_to_block[e]);
                }
            }
            RegOp::Return | RegOp::ReturnVoid | RegOp::Throw => {}
            _ => {
                if e < old_len {
                    succs[bi].push(pc_to_block[e]);
                }
            }
        }
    }
    for h in handlers.iter() {
        let hs = h.start as usize;
        let he = h.end as usize;
        let catch_pc = h.catch as usize;
        if catch_pc >= old_len {
            continue;
        }
        let cb = pc_to_block[catch_pc];
        for (bi, &(s, e)) in ranges.iter().enumerate() {
            if s < he && e > hs && !succs[bi].contains(&cb) {
                succs[bi].push(cb);
            }
        }
    }

    // ---- block use/def and fixed-point liveness ----
    let mut use_sets: Vec<Vec<bool>> = vec![vec![false; mr]; nb];
    let mut def_sets: Vec<Vec<bool>> = vec![vec![false; mr]; nb];
    for bi in 0..nb {
        let mut seen_def = vec![false; mr];
        for ins in &blocks[bi] {
            let rw = instr_rw(ins);
            if rw.reads_all {
                for x in 0..mr {
                    use_sets[bi][x] = true;
                    def_sets[bi][x] = true;
                    seen_def[x] = true;
                }
            } else {
                for r in rw.reads.iter().copied() {
                    let ru = r as usize;
                    if ru < mr && !seen_def[ru] {
                        use_sets[bi][ru] = true;
                    }
                }
                for w in rw.writes.iter().copied() {
                    let wu = w as usize;
                    if wu < mr {
                        def_sets[bi][wu] = true;
                        seen_def[wu] = true;
                    }
                }
            }
        }
    }
    let mut live_in: Vec<Vec<bool>> = vec![vec![false; mr]; nb];
    let mut live_out: Vec<Vec<bool>> = vec![vec![false; mr]; nb];
    loop {
        let mut changed = false;
        for bi in (0..nb).rev() {
            let mut out = vec![false; mr];
            for &succ in &succs[bi] {
                for x in 0..mr {
                    out[x] |= live_in[succ][x];
                }
            }
            let mut inn = vec![false; mr];
            for x in 0..mr {
                inn[x] = use_sets[bi][x] || (out[x] && !def_sets[bi][x]);
            }
            if out != live_out[bi] || inn != live_in[bi] {
                live_out[bi] = out;
                live_in[bi] = inn;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // ---- backward liveness: drop dead copies ----
    let mut new_code: Vec<Instr> = Vec::with_capacity(old_len);
    let mut map: Vec<usize> = vec![usize::MAX; old_len + 1];
    for bi in 0..nb {
        let (s, _e) = ranges[bi];
        let mut live = live_out[bi].clone();
        let block = &mut blocks[bi];
        let mut keep = vec![true; block.len()];
        for k in (0..block.len()).rev() {
            let ins = block[k];
            let rw = instr_rw(&ins);
            if rw.is_copy {
                let a = ins.a as usize;
                if a < mr && !live[a] {
                    keep[k] = false;
                    continue;
                }
                // Destination forwarding: prev writes temp src; Copy dst, src;
                // src is dead after the copy -> retarget prev to write dst and
                // remove the copy.
                let dst = ins.a;
                let src = ins.b;
                if dst != src && k > 0 && keep[k - 1] {
                    let src_i = src as usize;
                    if src_i < mr && !live[src_i] {
                        let prev = block[k - 1];
                        let prw = instr_rw(&prev);
                        if !prw.reads_all
                            && prev.a == src
                            && prw.writes.len() == 1
                            && prw.writes[0] == src
                            && can_retarget_dst(prev.op)
                        {
                            block[k - 1].a = dst;
                            keep[k] = false;
                            continue;
                        }
                    }
                }
            }
            if rw.reads_all {
                live.fill(true);
            } else {
                for w in rw.writes.iter().copied() {
                    if (w as usize) < mr {
                        live[w as usize] = false;
                    }
                }
                for r in rw.reads.iter().copied() {
                    if (r as usize) < mr {
                        live[r as usize] = true;
                    }
                }
            }
        }
        let mut kept: Vec<(usize, Instr)> = Vec::new();
        for (k, ins) in block.iter().enumerate() {
            if keep[k] {
                kept.push((k, *ins));
            }
        }
        fuse_block(&mut kept, &live_out[bi], fused_ops);
        for (k, ins) in kept {
            map[s + k] = new_code.len();
            new_code.push(ins);
        }
    }
    map[old_len] = new_code.len();
    let mut next = new_code.len();
    for i in (0..old_len).rev() {
        if map[i] == usize::MAX {
            map[i] = next;
        } else {
            next = map[i];
        }
    }
    for ins in &mut new_code {
        if matches!(
            ins.op,
            RegOp::Jump
                | RegOp::JumpIfFalse
                | RegOp::JumpIfTrue
                | RegOp::JumpIfFalseBinConst
                | RegOp::JumpIfTrueBinConst
                | RegOp::JumpIfFalseBinReg
                | RegOp::JumpIfTrueBinReg
        ) {
            let t = ins.imm as usize;
            if t <= old_len {
                ins.imm = map[t] as u32;
            }
        }
    }
    for h in handlers.iter_mut() {
        h.start = map[h.start as usize] as u32;
        h.end = map[h.end as usize] as u32;
        h.catch = map[h.catch as usize] as u32;
    }
    let old_calls = std::mem::take(out_calls);
    for (pc, slots) in old_calls {
        let p = pc as usize;
        if p <= old_len {
            out_calls.insert(map[p] as u32, slots);
        }
    }
    *code = new_code;
}

pub fn lower_function(input: &LowerInput) -> Result<Lowered, CompileError> {
    let code = input.code;
    let n = code.len();
    if n == 0 {
        return Ok(Lowered {
            reg: RegCode::default(),
            handlers: input.handlers.to_vec(),
            out_calls: HashMap::new(),
        });
    }
    if input.local_count > u16::MAX as u32 {
        return Err(err("function has too many local variables for register VM"));
    }

    // ---- pass 1: compute stack depth at every instruction ----
    let mut depth: Vec<Option<i32>> = vec![None; n];
    let mut handler_depths: Vec<Option<i32>> = vec![None; input.handlers.len()];
    let mut max_depth: i32 = 0;
    let mut queue: VecDeque<(usize, i32)> = VecDeque::new();

    fn assign(
        depth: &mut [Option<i32>],
        queue: &mut VecDeque<(usize, i32)>,
        pc: usize,
        d: i32,
    ) -> Result<(), CompileError> {
        if d < 0 {
            return Err(err(format!("register VM stack underflow at pc {}", pc)));
        }
        match depth[pc] {
            Some(old) => {
                if old != d {
                    return Err(err(format!(
                        "register VM inconsistent stack depth at pc {}: {} vs {}",
                        pc, old, d
                    )));
                }
            }
            None => {
                depth[pc] = Some(d);
                queue.push_back((pc, d));
            }
        }
        Ok(())
    }

    assign(&mut depth, &mut queue, 0, 0)?;
    while let Some((pc, d)) = queue.pop_front() {
        if d > max_depth {
            max_depth = d;
        }
        let op = &code[pc];
        if let Op::PushTry(idx) = op {
            let hi = *idx as usize;
            if hi < handler_depths.len() {
                match handler_depths[hi] {
                    Some(old) if old != d => {
                        return Err(err(format!(
                            "register VM inconsistent handler depth at handler {}",
                            hi
                        )));
                    }
                    _ => handler_depths[hi] = Some(d),
                }
                let catch_pc = input.handlers[hi].catch as usize;
                if catch_pc < n {
                    assign(&mut depth, &mut queue, catch_pc, d + 1)?;
                    if d + 1 > max_depth {
                        max_depth = d + 1;
                    }
                }
            }
        }
        let (pops, pushes) = stack_effect(op, input.classes)?;
        let pops_eff = if matches!(op, Op::Return) && d == 0 {
            0
        } else {
            pops
        };
        if matches!(op, Op::Pick(k) if d <= *k as i32) {
            return Err(err("register VM Pick out of range"));
        }
        if d < pops_eff {
            return Err(err(format!("register VM stack underflow at pc {}", pc)));
        }
        let next_depth = d - pops_eff + pushes;
        match op {
            Op::Jump(target) => {
                let t = *target as usize;
                if t >= n {
                    return Err(err("register VM jump target out of range"));
                }
                assign(&mut depth, &mut queue, t, next_depth)?;
            }
            Op::JumpIfFalse(target) | Op::JumpIfTrue(target) => {
                let t = *target as usize;
                if t >= n {
                    return Err(err("register VM jump target out of range"));
                }
                assign(&mut depth, &mut queue, t, next_depth)?;
                if pc + 1 < n {
                    assign(&mut depth, &mut queue, pc + 1, next_depth)?;
                }
            }
            Op::Return | Op::Throw => {}
            _ => {
                if pc + 1 < n {
                    assign(&mut depth, &mut queue, pc + 1, next_depth)?;
                }
            }
        }
    }

    let uses_full_args = input.collapse_param.is_some()
        || input.unnamed_rest_base > 0
        || code.iter().any(|op| {
            let argc = match op {
                Op::Call(a)
                | Op::CallVoid(a)
                | Op::CallMethod(_, a)
                | Op::CallMethodVoid(_, a)
                | Op::CallThisMethod(_, a)
                | Op::CallThisMethodVoid(_, a)
                | Op::CallSuperMethod(a)
                | Op::CallSuperMethodVoid(a)
                | Op::New(a) => a,
                _ => return false,
            };
            match argc {
                Argc::Omit => true,
                Argc::Args(kinds) => kinds
                    .iter()
                    .any(|k| matches!(k, CallArgKind::ExpandUnnamed)),
                Argc::Count(_) => false,
            }
        });

    // ---- pass 2: translate ----
    let mut b = Builder {
        _marker: std::marker::PhantomData,
        local_count: input.local_count as u16,
        out: Vec::with_capacity(n + n / 4),
        consts: Vec::new(),
        const_map: HashMap::new(),
        names: Vec::new(),
        name_map: HashMap::new(),
        call_specs: Vec::new(),
        prop_defs: Vec::new(),
        fused_ops: Vec::new(),
        patches: Vec::new(),
    };
    let mut pc_map: Vec<usize> = vec![usize::MAX; n + 1];

    // Intermediate instructions inside a fused pattern must not be jump
    // targets or handler boundaries.
    let mut barrier = vec![false; n];
    for op in code {
        match op {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                let t = *t as usize;
                if t < n {
                    barrier[t] = true;
                }
            }
            _ => {}
        }
    }
    for h in input.handlers {
        for p in [h.start as usize, h.end as usize, h.catch as usize] {
            if p < n {
                barrier[p] = true;
            }
        }
    }

    let mut pc = 0usize;
    while pc < n {
        pc_map[pc] = b.out.len();
        let Some(d) = depth[pc] else {
            pc += 1;
            continue;
        };
        // Peephole: LoadThis; GetMember(name) -> LoadThisGetMember.
        if matches!(&code[pc], Op::LoadThis) && pc + 1 < n && !barrier[pc + 1] {
            if let Op::GetMember(name) = &code[pc + 1] {
                let name_idx = b.intern_name(name);
                let dst = b.r_push(d);
                let idx = b.out.len();
                b.emit(RegOp::LoadThisGetMember, dst, 0, 0, name_idx);
                pc_map[pc] = idx;
                pc_map[pc + 1] = idx;
                pc += 2;
                continue;
            }
        }
        // Peephole: LoadLocal(s); ConstInt(k); Binary(op) ->
        //   BinLocalConst (with StoreLocal(s); Pop) or BinConst.
        if let Op::LoadLocal(slot) = &code[pc] {
            if pc + 2 < n && !barrier[pc + 1] && !barrier[pc + 2] {
                if let Op::Binary(bop) = &code[pc + 2] {
                    let opcode = binop_regop(*bop) as u32;
                    let cidx_opt = match &code[pc + 1] {
                        Op::ConstInt(k) => Some(b.const_int(*k)),
                        Op::ConstReal(k) => Some(b.const_real(*k)),
                        _ => None,
                    };
                    if let Some(cidx) = cidx_opt {
                        if pc + 3 < n && !barrier[pc + 3] && cidx <= u16::MAX as u32 {
                            if let Op::JumpIfFalse(t) | Op::JumpIfTrue(t) = &code[pc + 3] {
                                let jop = if matches!(&code[pc + 3], Op::JumpIfTrue(_)) {
                                    RegOp::JumpIfTrueBinConst
                                } else {
                                    RegOp::JumpIfFalseBinConst
                                };
                                let idx = b.out.len();
                                b.emit(
                                    jop,
                                    *slot as u16,
                                    opcode as u16,
                                    cidx as u16,
                                    0,
                                );
                                b.patches.push((idx, *t));
                                for k in pc..=pc + 3 {
                                    pc_map[k] = idx;
                                }
                                pc += 4;
                                continue;
                            }
                        }
                        let in_place = matches!(&code[pc + 1], Op::ConstInt(_))
                            && pc + 4 < n
                            && matches!(&code[pc + 3], Op::StoreLocal(s2) if s2 == slot)
                            && matches!(&code[pc + 4], Op::Pop)
                            && !barrier[pc + 3]
                            && !barrier[pc + 4];
                        if in_place {
                            let idx = b.out.len();
                            b.emit(
                                RegOp::BinLocalConst,
                                *slot as u16,
                                0,
                                opcode as u16,
                                cidx,
                            );
                            for k in pc..=pc + 4 {
                                pc_map[k] = idx;
                            }
                            pc += 5;
                            continue;
                        }
                        let idx = b.out.len();
                        let dst = b.r_push(d);
                        b.emit(RegOp::BinConst, dst, *slot as u16, opcode as u16, cidx);
                        for k in pc..=pc + 2 {
                            pc_map[k] = idx;
                        }
                        pc += 3;
                        continue;
                    }
                }
            }
            // Pattern B: LoadLocal(a); LoadLocal(b); Binary(op) -> direct 3-address op.
            if pc + 2 < n && !barrier[pc + 1] && !barrier[pc + 2] {
                if let (Op::LoadLocal(s2), Op::Binary(bop)) = (&code[pc + 1], &code[pc + 2]) {
                    let opcode = binop_regop(*bop) as u16;
                    if pc + 3 < n && !barrier[pc + 3] {
                        if let Op::JumpIfFalse(t) | Op::JumpIfTrue(t) = &code[pc + 3] {
                            let jop = if matches!(&code[pc + 3], Op::JumpIfTrue(_)) {
                                RegOp::JumpIfTrueBinReg
                            } else {
                                RegOp::JumpIfFalseBinReg
                            };
                            let idx = b.out.len();
                            b.emit(jop, *slot as u16, *s2 as u16, opcode, 0);
                            b.patches.push((idx, *t));
                            for k in pc..=pc + 3 {
                                pc_map[k] = idx;
                            }
                            pc += 4;
                            continue;
                        }
                    }
                    let idx = b.out.len();
                    let dst = b.r_push(d);
                    b.emit(
                        binop_regop(*bop),
                        dst,
                        *slot as u16,
                        *s2 as u16,
                        0,
                    );
                    for k in pc..=pc + 2 {
                        pc_map[k] = idx;
                    }
                    pc += 3;
                    continue;
                }
            }
            // Pattern C: LoadLocal(b); Binary(op) with lhs already on stack.
            if pc + 1 < n && !barrier[pc + 1] {
                if let Op::Binary(bop) = &code[pc + 1] {
                    let opcode = binop_regop(*bop) as u16;
                    if pc + 2 < n && !barrier[pc + 2] {
                        if let Op::JumpIfFalse(t) | Op::JumpIfTrue(t) = &code[pc + 2] {
                            let jop = if matches!(&code[pc + 2], Op::JumpIfTrue(_)) {
                                RegOp::JumpIfTrueBinReg
                            } else {
                                RegOp::JumpIfFalseBinReg
                            };
                            let idx = b.out.len();
                            let lhs = b.r_at(d, 0);
                            b.emit(jop, lhs, *slot as u16, opcode, 0);
                            b.patches.push((idx, *t));
                            for k in pc..=pc + 2 {
                                pc_map[k] = idx;
                            }
                            pc += 3;
                            continue;
                        }
                    }
                    let idx = b.out.len();
                    let dst = b.r_at(d, 0);
                    b.emit(binop_regop(*bop), dst, dst, *slot as u16, 0);
                    for k in pc..=pc + 1 {
                        pc_map[k] = idx;
                    }
                    pc += 2;
                    continue;
                }
            }
        }
        // General ConstInt/ConstReal + Binary -> BinConst.
        if pc + 1 < n && !barrier[pc + 1] {
            let cidx_opt = match &code[pc] {
                Op::ConstInt(k) => Some(b.const_int(*k)),
                Op::ConstReal(k) => Some(b.const_real(*k)),
                _ => None,
            };
            if let Some(cidx) = cidx_opt {
                if let Op::Binary(bop) = &code[pc + 1] {
                    let opcode = binop_regop(*bop) as u16;
                    if pc + 2 < n
                        && !barrier[pc + 2]
                        && cidx <= u16::MAX as u32
                    {
                        if let Op::JumpIfFalse(t) | Op::JumpIfTrue(t) = &code[pc + 2] {
                            let jop = if matches!(&code[pc + 2], Op::JumpIfTrue(_)) {
                                RegOp::JumpIfTrueBinConst
                            } else {
                                RegOp::JumpIfFalseBinConst
                            };
                            let idx = b.out.len();
                            let lhs = b.r_at(d, 0);
                            b.emit(jop, lhs, opcode, cidx as u16, 0);
                            b.patches.push((idx, *t));
                            for k in pc..=pc + 2 {
                                pc_map[k] = idx;
                            }
                            pc += 3;
                            continue;
                        }
                    }
                    let idx = b.out.len();
                    let dst = b.r_at(d, 0);
                    b.emit(
                        RegOp::BinConst,
                        dst,
                        dst,
                        opcode,
                        cidx,
                    );
                    for k in pc..=pc + 1 {
                        pc_map[k] = idx;
                    }
                    pc += 2;
                    continue;
                }
            }
        }
        match &code[pc] {
            Op::ConstInt(v) => {
                let idx = b.const_int(*v);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::ConstReal(v) => {
                let idx = b.const_real(*v);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::ConstStr(s) => {
                let idx = b.const_str(s);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::ConstOctet(o) => {
                let idx = b.const_octet(o);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::ConstVoid => {
                let idx = b.intern_const(ConstKey::Void, Value::Void);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::ConstNull => {
                let idx = b.intern_const(ConstKey::Null, Value::Null);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadConst, dst, 0, 0, idx);
            }
            Op::Pop => {
                // Stack depth is static; dead temporary registers are simply
                // reused by later pushes, so no clear instruction is needed.
            }
            Op::Dup => {
                let src = b.r_at(d, 0);
                let dst = b.r_push(d);
                b.emit(RegOp::Copy, dst, src, 0, 0);
            }
            Op::Pick(k) => {
                let src = b.r_at(d, *k as i32);
                let dst = b.r_push(d);
                b.emit(RegOp::Copy, dst, src, 0, 0);
            }
            Op::LoadLocal(slot) => {
                let dst = b.r_push(d);
                b.emit(RegOp::Copy, dst, *slot as u16, 0, 0);
            }
            Op::StoreLocal(slot) => {
                let src = b.r_at(d, 0);
                b.emit(RegOp::Copy, *slot as u16, src, 0, 0);
            }
            Op::LoadThisMember(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_push(d);
                b.emit(RegOp::LoadThisMember, dst, 0, 0, name_idx);
            }
            Op::StoreThisMember(name) => {
                let name_idx = b.intern_name(name);
                let val = b.r_at(d, 0);
                b.emit(RegOp::StoreThisMember, val, 0, 0, name_idx);
            }
            Op::LoadThis => {
                let dst = b.r_push(d);
                b.emit(RegOp::LoadThis, dst, 0, 0, 0);
            }
            Op::LoadGlobal => {
                let dst = b.r_push(d);
                b.emit(RegOp::LoadGlobal, dst, 0, 0, 0);
            }
            Op::LoadSuper => {
                let dst = b.r_push(d);
                b.emit(RegOp::LoadSuper, dst, 0, 0, 0);
            }
            Op::GetSuperMember => {
                let r = b.r_at(d, 0);
                b.emit(RegOp::GetSuperMember, r, r, 0, 0);
            }
            Op::SetSuperMember => {
                let dst = b.r_at(d, 1);
                let key = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::SetSuperMember, dst, key, val, 0);
            }
            Op::GetMember(name) => {
                let name_idx = b.intern_name(name);
                let r = b.r_at(d, 0);
                b.emit(RegOp::GetMember, r, r, 0, name_idx);
            }
            Op::SetMember(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::SetMember, dst, obj, val, name_idx);
            }
            Op::GetIndex => {
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let idx = b.r_at(d, 0);
                b.emit(RegOp::GetIndex, dst, obj, idx, 0);
            }
            Op::SetIndex => {
                let dst = b.r_at(d, 2);
                let obj = b.r_at(d, 2);
                let idx = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::SetIndex, dst, obj, idx, val as u32);
            }
            Op::DeleteMember(name) => {
                let name_idx = b.intern_name(name);
                let r = b.r_at(d, 0);
                b.emit(RegOp::DeleteMember, r, r, 0, name_idx);
            }
            Op::DeleteIndex => {
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let idx = b.r_at(d, 0);
                b.emit(RegOp::DeleteIndex, dst, obj, idx, 0);
            }
            Op::DeleteThisMember(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_push(d);
                b.emit(RegOp::DeleteThisMember, dst, 0, 0, name_idx);
            }
            Op::Unary(u) => {
                let r = b.r_at(d, 0);
                let code = unop_code(*u);
                b.emit(RegOp::Unary, r, r, 0, code);
            }
            Op::Binary(bop) => {
                let dst = b.r_at(d, 1);
                let lhs = b.r_at(d, 1);
                let rhs = b.r_at(d, 0);
                b.emit(binop_regop(*bop), dst, lhs, rhs, 0);
            }
            Op::Invalidate => {
                let r = b.r_at(d, 0);
                b.emit(RegOp::Invalidate, r, r, 0, 0);
            }
            Op::TypeOfMember(name) => {
                let name_idx = b.intern_name(name);
                let r = b.r_at(d, 0);
                b.emit(RegOp::TypeOfMember, r, r, 0, name_idx);
            }
            Op::TypeOfThisMember(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_push(d);
                b.emit(RegOp::TypeOfThisMember, dst, 0, 0, name_idx);
            }
            Op::TypeOfIndex => {
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let idx = b.r_at(d, 0);
                b.emit(RegOp::TypeOfIndex, dst, obj, idx, 0);
            }
            Op::SetMemberIgnore(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::SetMemberIgnore, dst, obj, val, name_idx);
            }
            Op::SetIndexIgnore => {
                let dst = b.r_at(d, 2);
                let obj = b.r_at(d, 2);
                let idx = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::SetIndexIgnore, dst, obj, idx, val as u32);
            }
            Op::GetMemberIgnore(name) => {
                let name_idx = b.intern_name(name);
                let r = b.r_at(d, 0);
                b.emit(RegOp::GetMemberIgnore, r, r, 0, name_idx);
            }
            Op::GetIndexIgnore => {
                let dst = b.r_at(d, 1);
                let obj = b.r_at(d, 1);
                let idx = b.r_at(d, 0);
                b.emit(RegOp::GetIndexIgnore, dst, obj, idx, 0);
            }
            Op::GetThisMemberIgnore(name) => {
                let name_idx = b.intern_name(name);
                let dst = b.r_push(d);
                b.emit(RegOp::GetThisMemberIgnore, dst, 0, 0, name_idx);
            }
            Op::StoreThisMemberIgnore(name) => {
                let name_idx = b.intern_name(name);
                let val = b.r_at(d, 0);
                b.emit(RegOp::StoreThisMemberIgnore, val, 0, 0, name_idx);
            }
            Op::DefaultPropGet => {
                let r = b.r_at(d, 0);
                b.emit(RegOp::DefaultPropGet, r, r, 0, 0);
            }
            Op::DefaultPropSet => {
                let dst = b.r_at(d, 1);
                let target = b.r_at(d, 1);
                let val = b.r_at(d, 0);
                b.emit(RegOp::DefaultPropSet, dst, target, val, 0);
            }
            Op::IsValid => {
                let r = b.r_at(d, 0);
                b.emit(RegOp::IsValid, r, r, 0, 0);
            }
            Op::Eval | Op::EvalVoid => {
                let r = b.r_at(d, 0);
                let op = if matches!(&code[pc], Op::Eval) {
                    RegOp::Eval
                } else {
                    RegOp::EvalVoid
                };
                b.emit(op, r, r, 0, 0);
            }
            Op::InContextOf => {
                let dst = b.r_at(d, 1);
                let callee = b.r_at(d, 1);
                let context = b.r_at(d, 0);
                b.emit(RegOp::InContextOf, dst, callee, context, 0);
            }
            Op::DefineProperty(name, getter, setter) => {
                let idx = b.prop_defs.len() as u32;
                b.prop_defs.push(PropDef {
                    name: Rc::from(name.as_str()),
                    getter: *getter,
                    setter: *setter,
                });
                b.emit(RegOp::DefineProperty, 0, 0, 0, idx);
            }
            Op::Jump(target) => {
                let idx = b.out.len();
                b.patches.push((idx, *target));
                b.emit(RegOp::Jump, 0, 0, 0, 0);
            }
            Op::JumpIfFalse(target) => {
                let cond = b.r_at(d, 0);
                let idx = b.out.len();
                b.patches.push((idx, *target));
                b.emit(RegOp::JumpIfFalse, cond, 0, 0, 0);
            }
            Op::JumpIfTrue(target) => {
                let cond = b.r_at(d, 0);
                let idx = b.out.len();
                b.patches.push((idx, *target));
                b.emit(RegOp::JumpIfTrue, cond, 0, 0, 0);
            }
            Op::Call(argc) => match argc {
                Argc::Count(n) => {
                    let base = b.r_at(d, *n as i32);
                    b.emit(RegOp::Call, base, base, *n as u16, 0);
                }
                Argc::Omit => {
                    let r = b.r_at(d, 0);
                    b.emit(RegOp::CallOmit, r, r, 0, 0);
                }
                Argc::Args(kinds) => {
                    let sc = argc_stack_count(argc) as i32;
                    let base = b.r_at(d, sc);
                    let spec = b.intern_spec(u32::MAX, kinds);
                    b.emit(RegOp::CallArgs, base, base, 0, spec);
                }
            },
            Op::CallVoid(argc) => match argc {
                Argc::Count(n) => {
                    let base = b.r_at(d, *n as i32);
                    b.emit(RegOp::CallVoid, 0, base, *n as u16, 0);
                }
                Argc::Omit => {
                    let r = b.r_at(d, 0);
                    b.emit(RegOp::CallVoidOmit, 0, r, 0, 0);
                }
                Argc::Args(kinds) => {
                    let sc = argc_stack_count(argc) as i32;
                    let base = b.r_at(d, sc);
                    let spec = b.intern_spec(u32::MAX, kinds);
                    b.emit(RegOp::CallVoidArgs, 0, base, 0, spec);
                }
            },
            Op::CallMethod(name, argc) => {
                let name_idx = b.intern_name(name);
                match argc {
                    Argc::Count(n) => {
                        let base = b.r_at(d, *n as i32);
                        b.emit(RegOp::CallMethod, base, base, *n as u16, name_idx);
                    }
                    Argc::Omit => {
                        let r = b.r_at(d, 0);
                        b.emit(RegOp::CallMethodOmit, r, r, 0, name_idx);
                    }
                    Argc::Args(kinds) => {
                        let sc = argc_stack_count(argc) as i32;
                        let base = b.r_at(d, sc);
                        let spec = b.intern_spec(name_idx, kinds);
                        b.emit(RegOp::CallMethodArgs, base, base, 0, spec);
                    }
                }
            }
            Op::CallMethodVoid(name, argc) => {
                let name_idx = b.intern_name(name);
                match argc {
                    Argc::Count(n) => {
                        let base = b.r_at(d, *n as i32);
                        b.emit(RegOp::CallMethodVoid, 0, base, *n as u16, name_idx);
                    }
                    Argc::Omit => {
                        let r = b.r_at(d, 0);
                        b.emit(RegOp::CallMethodVoidOmit, 0, r, 0, name_idx);
                    }
                    Argc::Args(kinds) => {
                        let sc = argc_stack_count(argc) as i32;
                        let base = b.r_at(d, sc);
                        let spec = b.intern_spec(name_idx, kinds);
                        b.emit(RegOp::CallMethodVoidArgs, 0, base, 0, spec);
                    }
                }
            }
            Op::CallThisMethod(name, argc) => {
                let name_idx = b.intern_name(name);
                match argc {
                    Argc::Count(n) => {
                        let base = b.slot(d - *n as i32);
                        b.emit(RegOp::CallThisMethod, base, base, *n as u16, name_idx);
                    }
                    Argc::Omit => {
                        let dst = b.r_push(d);
                        b.emit(RegOp::CallThisMethodOmit, dst, 0, 0, name_idx);
                    }
                    Argc::Args(kinds) => {
                        let sc = argc_stack_count(argc) as i32;
                        let base = b.slot(d - sc);
                        let spec = b.intern_spec(name_idx, kinds);
                        b.emit(RegOp::CallThisMethodArgs, base, base, 0, spec);
                    }
                }
            }
            Op::CallThisMethodVoid(name, argc) => {
                let name_idx = b.intern_name(name);
                match argc {
                    Argc::Count(n) => {
                        let base = b.slot(d - *n as i32);
                        b.emit(RegOp::CallThisMethodVoid, 0, base, *n as u16, name_idx);
                    }
                    Argc::Omit => {
                        b.emit(RegOp::CallThisMethodVoidOmit, 0, 0, 0, name_idx);
                    }
                    Argc::Args(kinds) => {
                        let sc = argc_stack_count(argc) as i32;
                        let base = b.slot(d - sc);
                        let spec = b.intern_spec(name_idx, kinds);
                        b.emit(RegOp::CallThisMethodVoidArgs, 0, base, 0, spec);
                    }
                }
            }
            Op::CallSuperMethod(argc) => match argc {
                Argc::Count(n) => {
                    let key = b.r_at(d, *n as i32);
                    b.emit(RegOp::CallSuperMethod, key, key, *n as u16, 0);
                }
                Argc::Omit => {
                    let key = b.r_at(d, 0);
                    b.emit(RegOp::CallSuperMethodOmit, key, key, 0, 0);
                }
                Argc::Args(kinds) => {
                    let sc = argc_stack_count(argc) as i32;
                    let key = b.r_at(d, sc);
                    let spec = b.intern_spec(u32::MAX, kinds);
                    b.emit(RegOp::CallSuperMethodArgs, key, key, 0, spec);
                }
            },
            Op::CallSuperMethodVoid(argc) => match argc {
                Argc::Count(n) => {
                    let key = b.r_at(d, *n as i32);
                    b.emit(RegOp::CallSuperMethodVoid, 0, key, *n as u16, 0);
                }
                Argc::Omit => {
                    let key = b.r_at(d, 0);
                    b.emit(RegOp::CallSuperMethodVoidOmit, 0, key, 0, 0);
                }
                Argc::Args(kinds) => {
                    let sc = argc_stack_count(argc) as i32;
                    let key = b.r_at(d, sc);
                    let spec = b.intern_spec(u32::MAX, kinds);
                    b.emit(RegOp::CallSuperMethodVoidArgs, 0, key, 0, spec);
                }
            },
            Op::New(argc) => match argc {
                Argc::Count(n) => {
                    let base = b.r_at(d, *n as i32);
                    b.emit(RegOp::New, base, base, *n as u16, 0);
                }
                Argc::Omit => {
                    let r = b.r_at(d, 0);
                    b.emit(RegOp::NewOmit, r, r, 0, 0);
                }
                Argc::Args(kinds) => {
                    let sc = argc_stack_count(argc) as i32;
                    let base = b.r_at(d, sc);
                    let spec = b.intern_spec(u32::MAX, kinds);
                    b.emit(RegOp::NewArgs, base, base, 0, spec);
                }
            },
            Op::Return => {
                if d > 0 {
                    let r = b.r_at(d, 0);
                    b.emit(RegOp::Return, r, 0, 0, 0);
                } else {
                    b.emit(RegOp::ReturnVoid, 0, 0, 0, 0);
                }
            }
            Op::Throw => {
                let r = b.r_at(d, 0);
                b.emit(RegOp::Throw, r, 0, 0, 0);
            }
            Op::PushTry(idx) => {
                b.emit(RegOp::PushTry, 0, 0, 0, *idx);
            }
            Op::PopTry => {
                b.emit(RegOp::PopTry, 0, 0, 0, 0);
            }
            Op::MakeClosure(idx) => {
                let dst = b.r_push(d);
                b.emit(RegOp::MakeClosure, dst, 0, 0, *idx);
            }
            Op::MakeClass(idx) => {
                let tpl = input
                    .classes
                    .get(*idx as usize)
                    .ok_or_else(|| err("internal error: bad class index"))?;
                let bc = tpl.base_count as i32;
                let dst = b.slot(d - bc);
                b.emit(RegOp::MakeClass, dst, bc as u16, 0, *idx);
            }
            Op::MakeClassDeferred(idx) => {
                let dst = b.r_push(d);
                b.emit(RegOp::MakeClassDeferred, dst, 0, 0, *idx);
            }
            Op::BindClassBases(count) => {
                let c = *count as i32;
                let dst = b.r_at(d, c);
                b.emit(RegOp::BindClassBases, dst, *count as u16, 0, 0);
            }
        }
        pc += 1;
    }
    pc_map[n] = b.out.len();

    // Patch jump targets to new instruction indices.
    for (idx, old_target) in &b.patches {
        let t = *old_target as usize;
        let mapped = *pc_map
            .get(t)
            .ok_or_else(|| err("register VM jump target out of range"))?;
        if mapped == usize::MAX {
            return Err(err("register VM jump target is unreachable"));
        }
        b.out[*idx].imm = mapped as u32;
    }

    // Remap handlers and out-argument writebacks.
    let mut handlers = Vec::with_capacity(input.handlers.len());
    let mut catch_regs = Vec::with_capacity(input.handlers.len());
    for (i, h) in input.handlers.iter().enumerate() {
        let map = |pc: u32| -> u32 {
            match pc_map.get(pc as usize) {
                Some(&m) if m != usize::MAX => m as u32,
                _ => 0,
            }
        };
        handlers.push(TryHandler {
            start: map(h.start),
            end: map(h.end),
            catch: map(h.catch),
        });
        let hd = handler_depths.get(i).copied().flatten().unwrap_or(0);
        let reg = b.local_count as i32 + hd;
        if reg < 0 || reg > u16::MAX as i32 {
            return Err(err("register VM catch register out of range"));
        }
        catch_regs.push(reg as u16);
    }
    let mut out_calls = HashMap::new();
    for (old_pc, slots) in input.out_calls {
        if let Some(&new_pc) = pc_map.get(*old_pc as usize) {
            if new_pc != usize::MAX {
                out_calls.insert(new_pc as u32, slots.clone());
            }
        }
    }

    let max_regs_i = b.local_count as i32 + max_depth;
    if max_regs_i < 0 || max_regs_i > u16::MAX as i32 {
        return Err(err("function needs too many registers for register VM"));
    }
    optimize_copies(
        &mut b.out,
        &mut handlers,
        &mut out_calls,
        &mut b.fused_ops,
        b.local_count,
        max_regs_i as u16,
    );
    Ok(Lowered {
        reg: RegCode {
            code: b.out,
            consts: b.consts,
            names: b.names,
            call_specs: b.call_specs,
            prop_defs: b.prop_defs,
            fused_ops: b.fused_ops,
            catch_regs,
            max_regs: max_regs_i as u16,
            uses_full_args,
        },
        handlers,
        out_calls,
    })
}
