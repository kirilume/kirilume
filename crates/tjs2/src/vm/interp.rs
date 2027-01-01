use super::*;
use crate::bytecode::{CallSpec, FunctionProto, Instr, RegOp};

#[inline(always)]
fn fast_truthy(v: &Value) -> bool {
    match v {
        Value::Void | Value::Null => false,
        Value::Integer(i) => *i != 0,
        Value::Real(r) => *r != 0.0 && !r.is_nan(),
        Value::Object(_) | Value::Octet(_) => true,
        Value::String(_) => ops::truthy(v),
    }
}

fn unop_from_code(code: u32) -> UnOp {
    match code {
        0 => UnOp::Neg,
        1 => UnOp::Not,
        2 => UnOp::BitNot,
        3 => UnOp::TypeOf,
        4 => UnOp::TypeOfOrUndefined,
        5 => UnOp::CharCode,
        6 => UnOp::CharFrom,
        7 => UnOp::ToNumber,
        8 => UnOp::ToInt,
        9 => UnOp::ToReal,
        10 => UnOp::ToString,
        _ => UnOp::ToOctet,
    }
}

#[inline(always)]
fn fast_binop(code: u16, lhs: &Value, rhs: &Value) -> Option<Value> {
    if let (Value::Integer(a), Value::Integer(b)) = (lhs, rhs) {
        let (a, b) = (*a, *b);
        return match code {
            x if x == RegOp::Add as u16 => Some(Value::Integer(a.wrapping_add(b))),
            x if x == RegOp::Sub as u16 => Some(Value::Integer(a.wrapping_sub(b))),
            x if x == RegOp::Mul as u16 => Some(Value::Integer(a.wrapping_mul(b))),
            x if x == RegOp::BitAnd as u16 => Some(Value::Integer(a & b)),
            x if x == RegOp::BitOr as u16 => Some(Value::Integer(a | b)),
            x if x == RegOp::BitXor as u16 => Some(Value::Integer(a ^ b)),
            x if x == RegOp::Shl as u16 => {
                Some(Value::Integer(a.wrapping_shl((b & 63) as u32)))
            }
            x if x == RegOp::Shr as u16 => {
                Some(Value::Integer(a.wrapping_shr((b & 63) as u32)))
            }
            x if x == RegOp::Ushr as u16 => {
                Some(Value::Integer(((a as u64) >> ((b & 63) as u32)) as i64))
            }
            x if x == RegOp::StrictEq as u16 => Some(Value::Integer((a == b) as i64)),
            x if x == RegOp::StrictNeq as u16 => Some(Value::Integer((a != b) as i64)),
            x if x == RegOp::Lt as u16 => Some(Value::Integer((a < b) as i64)),
            x if x == RegOp::Le as u16 => Some(Value::Integer((a <= b) as i64)),
            x if x == RegOp::Gt as u16 => Some(Value::Integer((a > b) as i64)),
            x if x == RegOp::Ge as u16 => Some(Value::Integer((a >= b) as i64)),
            x if x == RegOp::Eq as u16 => {
                Some(Value::Integer((a as f64 == b as f64) as i64))
            }
            x if x == RegOp::Neq as u16 => {
                Some(Value::Integer((a as f64 != b as f64) as i64))
            }
            _ => None,
        };
    }
    None
}

fn binop_from_code(code: u16) -> BinOp {
    match code {
        x if x == RegOp::Add as u16 => BinOp::Add,
        x if x == RegOp::Sub as u16 => BinOp::Sub,
        x if x == RegOp::Mul as u16 => BinOp::Mul,
        x if x == RegOp::Div as u16 => BinOp::Div,
        x if x == RegOp::Mod as u16 => BinOp::Mod,
        x if x == RegOp::Idiv as u16 => BinOp::Idiv,
        x if x == RegOp::BitAnd as u16 => BinOp::BitAnd,
        x if x == RegOp::BitOr as u16 => BinOp::BitOr,
        x if x == RegOp::BitXor as u16 => BinOp::BitXor,
        x if x == RegOp::Shl as u16 => BinOp::Shl,
        x if x == RegOp::Shr as u16 => BinOp::Shr,
        x if x == RegOp::Ushr as u16 => BinOp::Ushr,
        x if x == RegOp::Eq as u16 => BinOp::Eq,
        x if x == RegOp::Neq as u16 => BinOp::Neq,
        x if x == RegOp::StrictEq as u16 => BinOp::StrictEq,
        x if x == RegOp::StrictNeq as u16 => BinOp::StrictNeq,
        x if x == RegOp::Lt as u16 => BinOp::Lt,
        x if x == RegOp::Le as u16 => BinOp::Le,
        x if x == RegOp::Gt as u16 => BinOp::Gt,
        x if x == RegOp::Ge as u16 => BinOp::Ge,
        x if x == RegOp::InstanceOf as u16 => BinOp::InstanceOf,
        x if x == RegOp::LAnd as u16 => BinOp::LAnd,
        _ => BinOp::LOr,
    }
}

fn regop_binop(op: RegOp) -> BinOp {
    match op {
        RegOp::Add => BinOp::Add,
        RegOp::Sub => BinOp::Sub,
        RegOp::Mul => BinOp::Mul,
        RegOp::Div => BinOp::Div,
        RegOp::Mod => BinOp::Mod,
        RegOp::Idiv => BinOp::Idiv,
        RegOp::BitAnd => BinOp::BitAnd,
        RegOp::BitOr => BinOp::BitOr,
        RegOp::BitXor => BinOp::BitXor,
        RegOp::Shl => BinOp::Shl,
        RegOp::Shr => BinOp::Shr,
        RegOp::Ushr => BinOp::Ushr,
        RegOp::Eq => BinOp::Eq,
        RegOp::Neq => BinOp::Neq,
        RegOp::StrictEq => BinOp::StrictEq,
        RegOp::StrictNeq => BinOp::StrictNeq,
        RegOp::Lt => BinOp::Lt,
        RegOp::Le => BinOp::Le,
        RegOp::Gt => BinOp::Gt,
        RegOp::Ge => BinOp::Ge,
        RegOp::InstanceOf => BinOp::InstanceOf,
        RegOp::LAnd => BinOp::LAnd,
        RegOp::LOr => BinOp::LOr,
        _ => BinOp::Add,
    }
}

fn take_args_start(vm: &mut Vm, regs: &mut [Value], start: u16, argc: u16) -> Vec<Value> {
    let n = argc as usize;
    let mut out = vm.arg_pool.pop().unwrap_or_default();
    out.clear();
    if out.capacity() < n {
        out.reserve(n);
    }
    let s = start as usize;
    for i in 0..n {
        out.push(std::mem::replace(&mut regs[s + i], Value::Void));
    }
    out
}

fn take_args_spec(
    vm: &mut Vm,
    regs: &mut [Value],
    start: u16,
    spec: &CallSpec,
    unnamed_base: u32,
    call_args: &[Value],
) -> Vec<Value> {
    let mut out = vm.arg_pool.pop().unwrap_or_default();
    out.clear();
    let mut vi = 0usize;
    for k in &spec.kinds {
        match k {
            CallArgKind::Value => {
                let slot = start as usize + vi;
                vi += 1;
                out.push(std::mem::replace(&mut regs[slot], Value::Void));
            }
            CallArgKind::ExpandArray => {
                let slot = start as usize + vi;
                vi += 1;
                let v = std::mem::replace(&mut regs[slot], Value::Void);
                if let Value::Object(id) = v {
                    if let Ok(st) = vm.native_state::<crate::array::ArrayState>(id) {
                        out.extend(st.items.iter().cloned());
                    }
                }
            }
            CallArgKind::ExpandUnnamed => {
                let base = unnamed_base as usize;
                if base < call_args.len() {
                    out.extend(call_args[base..].iter().cloned());
                }
            }
        }
    }
    out
}

/// Safe view over the current frame's register window. The lowering pass
/// guarantees every operand is within max_regs; indexing remains
/// bounds-checked as normal safe Rust.
struct RegFile<'a> {
    regs: &'a mut [Value],
}

impl<'a> RegFile<'a> {
    #[inline(always)]
    fn get<I: Into<usize>>(&self, i: I) -> &Value {
        &self.regs[i.into()]
    }
    #[inline(always)]
    fn get_mut(&mut self, i: usize) -> &mut Value {
        &mut self.regs[i]
    }
    #[inline(always)]
    fn take(&mut self, i: u16) -> Value {
        std::mem::replace(&mut self.regs[i as usize], Value::Void)
    }
}

impl Vm {
    // ---- execution --------------------------------------------------------

    /// Run the program entry point and return its completion value.
    pub fn run(&mut self) -> Result<Value, TjsThrow> {
        let entry = self
            .program
            .function(self.program.entry)
            .ok_or_else(|| TjsThrow::error("internal error: missing entry function"))?;
        let globals = self.globals;
        self.invoke(&entry, Some(globals), None, Vec::new(), None)
    }

    pub(super) fn invoke(
        &mut self,
        proto: &Rc<FunctionProto>,
        this_obj: Option<ObjId>,
        super_class: Option<ObjId>,
        args: Vec<Value>,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        match self.invoke_inner(proto, this_obj, super_class, args, closure_self) {
            Ok(v) => Ok(v),
            Err(e) => Err(e.with_frame(&proto.name)),
        }
    }

    pub(super) fn recycle_args(&mut self, mut args: Vec<Value>) {
        if args.capacity() <= 32 && self.arg_pool.len() < 64 {
            args.clear();
            self.arg_pool.push(args);
        }
    }

    pub(crate) fn recycle_legacy_slots(&mut self, mut slots: Vec<Option<i32>>) {
        if slots.capacity() <= 32 && self.legacy_slot_pool.len() < 64 {
            slots.clear();
            self.legacy_slot_pool.push(slots);
        }
    }

    pub(super) fn invoke_inner(
        &mut self,
        proto: &Rc<FunctionProto>,
        this_obj: Option<ObjId>,
        super_class: Option<ObjId>,
        mut args: Vec<Value>,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let mut frame = self.frame_pool.pop().unwrap_or_default();
        frame.pc = 0;
        frame.try_stack.clear();
        frame.this_obj = this_obj;
        frame.super_class = super_class;
        frame.unnamed_rest_base = proto.unnamed_rest_base;
        frame.closure_self = closure_self;

        let maxr = proto.reg.max_regs as usize;
        if frame.regs.len() > maxr {
            frame.regs.truncate(maxr);
        } else if frame.regs.len() < maxr {
            if frame.regs.capacity() < maxr {
                frame.regs.reserve(maxr);
            }
            frame.regs.resize(maxr, Value::Void);
        }
        for r in frame.regs.iter_mut() {
            *r = Value::Void;
        }

        let nlocals = proto.local_count as usize;
        let nparams = proto.params.len().min(nlocals).min(maxr);
        let keep_args = proto.reg.uses_full_args || proto.collapse_param.is_some();
        if keep_args {
            for i in 0..nparams {
                if let Some(a) = args.get(i) {
                    frame.regs[i] = a.clone();
                }
            }
            if let Some(cp) = proto.collapse_param {
                let start = cp as usize;
                let tail: Vec<Value> = if start < args.len() {
                    args[start..].to_vec()
                } else {
                    Vec::new()
                };
                let arr = crate::array::new_array_object(self, tail);
                if let Some(slot) = frame.regs.get_mut(cp as usize) {
                    *slot = Value::Object(arr);
                }
            }
            frame.call_args = args;
        } else {
            for i in 0..nparams {
                if i < args.len() {
                    frame.regs[i] = std::mem::replace(&mut args[i], Value::Void);
                }
            }
            self.recycle_args(args);
            frame.call_args.clear();
        }

        self.finish_frame(proto, frame)
    }

    fn finish_frame(
        &mut self,
        proto: &Rc<FunctionProto>,
        mut frame: Frame,
    ) -> Result<Value, TjsThrow> {
        let this_id = frame.this_obj.unwrap_or(self.globals);
        self.current_this.push(this_id);
        self.trace_stack.push(TraceFrame::Proto(proto.clone()));
        let result = self.run_frame(proto, &mut frame);
        self.trace_stack.pop();
        self.current_this.pop();

        frame.pc = 0;
        frame.try_stack.clear();
        frame.this_obj = None;
        frame.super_class = None;
        frame.closure_self = None;
        frame.unnamed_rest_base = 0;
        if frame.call_args.capacity() <= 32 && self.arg_pool.len() < 64 {
            let mut a = std::mem::take(&mut frame.call_args);
            a.clear();
            self.arg_pool.push(a);
        } else {
            frame.call_args.clear();
        }
        if self.frame_pool.len() < 64 {
            self.frame_pool.push(frame);
        }
        result
    }

    /// Fast invocation path for a register-VM script closure whose arguments
    /// are already contiguous in the caller's register window. Arguments are
    /// moved directly into the callee frame without an intermediate Vec.
    pub(super) fn invoke_reg_args(
        &mut self,
        proto: &Rc<FunctionProto>,
        this_obj: Option<ObjId>,
        super_class: Option<ObjId>,
        caller_regs: &mut [Value],
        arg_start: usize,
        argc: usize,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let keep_args = proto.reg.uses_full_args || proto.collapse_param.is_some();
        if keep_args {
            let mut args = Vec::with_capacity(argc);
            for i in 0..argc {
                args.push(
                    caller_regs
                        .get(arg_start + i)
                        .cloned()
                        .unwrap_or(Value::Void),
                );
            }
            return self.invoke_inner(proto, this_obj, super_class, args, closure_self);
        }
        let mut frame = self.frame_pool.pop().unwrap_or_default();
        frame.pc = 0;
        frame.try_stack.clear();
        frame.this_obj = this_obj;
        frame.super_class = super_class;
        frame.unnamed_rest_base = proto.unnamed_rest_base;
        frame.closure_self = closure_self;
        let maxr = proto.reg.max_regs as usize;
        if frame.regs.len() > maxr {
            frame.regs.truncate(maxr);
        } else if frame.regs.len() < maxr {
            if frame.regs.capacity() < maxr {
                frame.regs.reserve(maxr);
            }
            frame.regs.resize(maxr, Value::Void);
        }
        for r in frame.regs.iter_mut() {
            *r = Value::Void;
        }
        let nlocals = proto.local_count as usize;
        let nparams = proto.params.len().min(nlocals).min(maxr);
        for i in 0..nparams {
            if i < argc {
                if let Some(slot) = caller_regs.get_mut(arg_start + i) {
                    frame.regs[i] = std::mem::replace(slot, Value::Void);
                }
            }
        }
        frame.call_args.clear();
        self.finish_frame(proto, frame)
    }

    /// Enable the TJS2 "missing" member hook on id.
    pub fn enable_call_missing(&mut self, id: ObjId) {
        self.call_missing.insert(id);
    }

    /// Native-code default property assignment (*obj = val); lets custom
    /// missing hooks return a value through the property proxy object.
    pub fn set_default_prop(
        &mut self,
        target: &Value,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        self.default_prop_set_value(target, caller_this, val)
    }

    /// Current script stack trace (Scripts.getTraceString semantics).
    pub fn get_trace_string(&mut self, limit: i64) -> String {
        let n = self.trace_stack.len();
        let take = if limit <= 0 {
            n
        } else {
            (limit as usize).min(n)
        };
        let start = n - take;
        self.trace_stack[start..]
            .iter()
            .rev()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn run_frame(
        &mut self,
        proto: &Rc<FunctionProto>,
        frame: &mut Frame,
    ) -> Result<Value, TjsThrow> {
        let code: &[Instr] = &proto.reg.code;
        let reg_names: &[Rc<str>] = &proto.reg.names;
        let Frame {
            regs: frame_regs,
            this_obj,
            super_class,
            try_stack,
            call_args,
            unnamed_rest_base,
            closure_self,
            ..
        } = frame;
        let this_obj = *this_obj;
        let super_class = *super_class;
        let unnamed_rest_base = *unnamed_rest_base;
        let closure_self = *closure_self;
        let mut regs = RegFile { regs: frame_regs.as_mut_slice() };
        let mut pc = 0usize;
        macro_rules! dispatch_try {
            ($label:lifetime, $e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(t) => {
                        pc = self.dispatch_throw(proto, pc, try_stack, regs.regs, t)?;
                        continue $label;
                    }
                }
            };
        }
        'interp: loop {
            if pc >= code.len() {
                return Ok(Value::Void);
            }
            let ins = code[pc];
            match ins.op {
                RegOp::Nop => {
                    pc += 1;
                }
                RegOp::LoadConst => {
                    *regs.get_mut(ins.a as usize) = proto.reg.consts[ins.imm as usize].clone();
                    pc += 1;
                }
                RegOp::Move => {
                    let v = regs.take(ins.b);
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::Copy => {
                    let v = regs.get(ins.b as usize).clone();
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::Clear => {
                    *regs.get_mut(ins.a as usize) = Value::Void;
                    pc += 1;
                }
                RegOp::LoadThis => {
                    let this_id = this_obj.unwrap_or(self.globals);
                    *regs.get_mut(ins.a as usize) = Value::Object(this_id);
                    pc += 1;
                }
                RegOp::LoadGlobal => {
                    *regs.get_mut(ins.a as usize) = Value::Object(self.globals);
                    pc += 1;
                }
                RegOp::LoadSuper => {
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    *regs.get_mut(ins.a as usize) = Value::Object(sup);
                    pc += 1;
                }
                RegOp::LoadThisMember => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let fast = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => match o.props.get(name.as_ref()) {
                            Some(PropSlot::Data(v)) if self.fast_member_readable(v) => {
                                Some(v.clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let v = match fast {
                        Some(v) => v,
                        None => dispatch_try!('interp, self.get_this_member(this_id, name)),
                    };
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::StoreThisMember => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let fast_scalar = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => matches!(
                            o.props.get(name.as_ref()),
                            Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_))
                        ),
                        _ => false,
                    };
                    if fast_scalar {
                        let v = regs.get(ins.a as usize).clone();
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if let Some(PropSlot::Data(dv)) = o.props.get_mut(name.as_ref()) {
                                *dv = v;
                            }
                        }
                        pc += 1;
                        continue;
                    }
                    let v = regs.get(ins.a as usize).clone();
                    let globals = self.globals;
                    let target = match dispatch_try!('interp, self.resolve_member(this_id, name)) {
                        Some(_) => this_id,
                        None => {
                            if this_id != globals {
                                match dispatch_try!('interp, self.resolve_member(globals, name)) {
                                    Some(_) => globals,
                                    None => {
                                        let t = TjsThrow::error(format!(
                                            "Member \"{}\" does not exist",
                                            name
                                        ));
                                        dispatch_try!('interp, Err::<(), TjsThrow>(t));
                                        continue;
                                    }
                                }
                            } else {
                                let t =
                                    TjsThrow::error(format!("Member \"{}\" does not exist", name));
                                dispatch_try!('interp, Err::<(), TjsThrow>(t));
                                continue;
                            }
                        }
                    };
                    dispatch_try!('interp, self.set_on_object(target, name, v));
                    pc += 1;
                }
                RegOp::GetMember => {
                    let obj = regs.get(ins.b).clone();
                    let name = &reg_names[ins.imm as usize];
                    if let Value::Object(id) = &obj {
                        let id = *id;
                        if let Some(o) = self.arena.get(id) {
                            if !o.invalidated {
                                if let Some(PropSlot::Data(v)) = o.props.get(name.as_ref()) {
                                    if !matches!(v, Value::Object(_)) {
                                        *regs.get_mut(ins.a as usize) = v.clone();
                                        pc += 1;
                                        continue 'interp;
                                    }
                                }
                            }
                        }
                    }
                    let v = dispatch_try!('interp, self.get_prop_value(&obj, name));
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::SetMember => {
                    let obj = regs.get(ins.b).clone();
                    let val = regs.get(ins.c).clone();
                    let name = &reg_names[ins.imm as usize];
                    if let Value::Object(id) = &obj {
                        let id = *id;
                        if !self.is_prop_sticky(id, name)
                            && (self.call_missing.is_empty()
                                || !self.call_missing.contains(&id))
                        {
                            if let Some(o) = self.arena.get_mut(id) {
                                if !o.invalidated {
                                    if let Some(slot) = o.props.get_mut(name.as_ref()) {
                                        match slot {
                                            PropSlot::Data(v)
                                                if !matches!(v, Value::Object(_)) =>
                                            {
                                                *v = val.clone();
                                                *regs.get_mut(ins.a as usize) = val;
                                                pc += 1;
                                                continue 'interp;
                                            }
                                            PropSlot::NativeMethod(_)
                                            | PropSlot::NativeCtor(_) => {
                                                *slot = PropSlot::Data(val.clone());
                                                *regs.get_mut(ins.a as usize) = val;
                                                pc += 1;
                                                continue 'interp;
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                    dispatch_try!('interp, self.set_prop_value(&obj, name, val.clone()));
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::GetIndex => {
                    let idx = regs.get(ins.c).clone();
                    let obj = regs.get(ins.b).clone();
                    let v = dispatch_try!('interp, self.get_index(&obj, &idx));
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::SetIndex => {
                    let val = regs.get(ins.imm as u16).clone();
                    let idx = regs.get(ins.c).clone();
                    let obj = regs.get(ins.b).clone();
                    dispatch_try!('interp, self.set_index(&obj, &idx, val.clone()));
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::DeleteMember => {
                    let obj = regs.get(ins.b).clone();
                    let name = &reg_names[ins.imm as usize];
                    let deleted = self.delete_member(&obj, name);
                    *regs.get_mut(ins.a as usize) = Value::bool(deleted);
                    pc += 1;
                }
                RegOp::DeleteIndex => {
                    let idx = regs.get(ins.c).clone();
                    let obj = regs.get(ins.b).clone();
                    let deleted = dispatch_try!('interp, self.delete_index(&obj, &idx));
                    *regs.get_mut(ins.a as usize) = Value::bool(deleted);
                    pc += 1;
                }
                RegOp::DeleteThisMember => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let globals = self.globals;
                    let mut deleted = false;
                    if let Some(o) = self.arena.get_mut(this_id) {
                        deleted = o.props.remove(name.as_ref()).is_some();
                    }
                    if !deleted && this_id != globals {
                        if let Some(o) = self.arena.get_mut(globals) {
                            deleted = o.props.remove(name.as_ref()).is_some();
                        }
                    }
                    *regs.get_mut(ins.a as usize) = Value::bool(deleted);
                    pc += 1;
                }
                RegOp::GetSuperMember => {
                    let key = regs.get(ins.b).clone();
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    // `super.name` resolves from the base class but runs
                    // getters/property objects with the current instance as
                    // `this` (mirrors reference super member access).
                    let v = match dispatch_try!('interp, self.resolve_member(sup, &name)) {
                        Some(hit) => match &hit.slot {
                            PropSlot::Accessor { get, .. } => {
                                dispatch_try!('interp, self.call_getter(this_id, *get))
                            }
                            PropSlot::Data(v) => {
                                if let Some((pctx, pthis)) =
                                    legacy::legacy_property_getter_info(self, v)
                                {
                                    let sel = pthis.unwrap_or(this_id);
                                    dispatch_try!('interp, legacy::call_legacy_property_get(self, &pctx, sel))
                                } else if let Value::Object(pid) = v {
                                    if self.is_property_object(*pid) {
                                        let sel = self.property_object_this(*pid).unwrap_or(this_id);
                                        dispatch_try!('interp, self.property_object_get(*pid, sel))
                                    } else {
                                        v.clone()
                                    }
                                } else {
                                    v.clone()
                                }
                            }
                            _ => dispatch_try!('interp, self.member_get(sup, hit)),
                        },
                        None => dispatch_try!('interp, self.get_prop_value(&Value::Object(this_id), &name)),
                    };
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::SetSuperMember => {
                    let val = regs.get(ins.c).clone();
                    let key = regs.get(ins.b).clone();
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    // `super.name = v` must write through the base class's
                    // member (accessor / legacy property / property object)
                    // instead of re-entering the derived class override.
                    let mut handled = false;
                    if let Some(hit) = dispatch_try!('interp, self.resolve_member(sup, &name)) {
                        match hit.slot {
                            PropSlot::Accessor { set, .. } => {
                                dispatch_try!('interp, self.call_setter(this_id, set, val.clone(), &name));
                                handled = true;
                            }
                            PropSlot::Data(v) => {
                                if let Some((pctx, pthis)) =
                                    legacy::legacy_property_getter_info(self, &v)
                                {
                                    let sel = pthis.unwrap_or(this_id);
                                    dispatch_try!('interp, legacy::call_legacy_property_set(self, &pctx, sel, val.clone()));
                                    handled = true;
                                } else if let Value::Object(pid) = &v {
                                    if self.is_property_object(*pid) {
                                        let sel = self.property_object_this(*pid).unwrap_or(this_id);
                                        dispatch_try!('interp, self.property_object_set(*pid, sel, val.clone()));
                                        handled = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if !handled {
                        dispatch_try!('interp, self.set_prop_ignore(&Value::Object(this_id), &name, val.clone()));
                    }
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::Unary => {
                    let fast = match (ins.imm, regs.get(ins.b as usize)) {
                        (0, Value::Integer(i)) => Some(Value::Integer(i.wrapping_neg())),
                        (1, v) => Some(Value::Integer(if fast_truthy(v) { 0 } else { 1 })),
                        (8, Value::Integer(i)) => Some(Value::Integer(*i)),
                        (7, Value::Integer(i)) => Some(Value::Integer(*i)),
                        _ => None,
                    };
                    let r = match fast {
                        Some(v) => v,
                        None => {
                            let v = regs.get(ins.b as usize).clone();
                            ops::unary(unop_from_code(ins.imm), &v)
                        }
                    };
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::BinConst => {
                    let a = ins.a as usize;
                    let b = ins.b as usize;
                    let cidx = ins.imm as usize;
                    if a == b {
                        let mut done = false;
                        {
                            let slot = &mut regs.regs[a];
                            if let Some(v) = fast_binop(ins.c, slot, &proto.reg.consts[cidx]) {
                                *slot = v;
                                done = true;
                            }
                        }
                        if done {
                            pc += 1;
                            continue 'interp;
                        }
                    } else if let Some(v) =
                        fast_binop(ins.c, regs.get(b), &proto.reg.consts[cidx])
                    {
                        regs.regs[a] = v;
                        pc += 1;
                        continue 'interp;
                    }
                    let lhs = regs.get(b).clone();
                    let rhs = proto.reg.consts[cidx].clone();
                    let r = dispatch_try!(
                        'interp,
                        ops::binary(binop_from_code(ins.c), &lhs, &rhs)
                    );
                    regs.regs[a] = r;
                    pc += 1;
                }
                RegOp::BinLocalConst => {
                    let a = ins.a as usize;
                    let cidx = ins.imm as usize;
                    let mut done = false;
                    {
                        let slot = &mut regs.regs[a];
                        if let Some(v) = fast_binop(ins.c, slot, &proto.reg.consts[cidx]) {
                            *slot = v;
                            done = true;
                        }
                    }
                    if done {
                        pc += 1;
                        continue 'interp;
                    }
                    let lhs = regs.get(a).clone();
                    let rhs = proto.reg.consts[cidx].clone();
                    let r = dispatch_try!(
                        'interp,
                        ops::binary(binop_from_code(ins.c), &lhs, &rhs)
                    );
                    regs.regs[a] = r;
                    pc += 1;
                }
                RegOp::BinarySetMember => {
                    let spec = &proto.reg.fused_ops[ins.imm as usize];
                    let name = &reg_names[spec.name_idx as usize];
                    let obj = regs.get(ins.b).clone();
                    let lhs = regs.get(spec.lhs_reg as usize).clone();
                    let rhs = regs.get(spec.rhs_reg as usize).clone();
                    let new = match fast_binop(spec.op_code, &lhs, &rhs) {
                        Some(v) => v,
                        None => dispatch_try!(
                            'interp,
                            ops::binary(binop_from_code(spec.op_code), &lhs, &rhs)
                        ),
                    };
                    if !self.try_set_own_scalar(&obj, name, new.clone()) {
                        dispatch_try!('interp, self.set_prop_value(&obj, name, new.clone()));
                    }
                    *regs.get_mut(ins.a as usize) = new;
                    pc += 1;
                }
                RegOp::MemberBinConst => {
                    let spec = &proto.reg.fused_ops[ins.imm as usize];
                    let name = &reg_names[spec.name_idx as usize];
                    let obj = regs.get(ins.b).clone();
                    let rhs = &proto.reg.consts[spec.const_idx as usize];
                    // Fast path: read-modify-write an own scalar data slot in
                    // place with a single property-table probe.
                    if let Value::Object(id) = &obj {
                        let id = *id;
                        if !self.is_prop_sticky(id, name)
                            && (self.call_missing.is_empty() || !self.call_missing.contains(&id))
                        {
                            if let Some(o) = self.arena.get_mut(id) {
                                if !o.invalidated {
                                    if let Some(PropSlot::Data(v)) =
                                        o.props.get_mut(name.as_ref())
                                    {
                                        if !matches!(v, Value::Object(_)) {
                                            if let Some(new) = fast_binop(spec.op_code, v, rhs) {
                                                *v = new.clone();
                                                *regs.get_mut(ins.a as usize) = new;
                                                pc += 1;
                                                continue 'interp;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let old = dispatch_try!('interp, self.get_prop_value(&obj, name));
                    let new = match fast_binop(spec.op_code, &old, rhs) {
                        Some(v) => v,
                        None => {
                            let rr = rhs.clone();
                            dispatch_try!(
                                'interp,
                                ops::binary(binop_from_code(spec.op_code), &old, &rr)
                            )
                        }
                    };
                    if !self.try_set_own_scalar(&obj, name, new.clone()) {
                        dispatch_try!('interp, self.set_prop_value(&obj, name, new.clone()));
                    }
                    *regs.get_mut(ins.a as usize) = new;
                    pc += 1;
                }
                RegOp::IndexBinConst => {
                    let spec = &proto.reg.fused_ops[ins.imm as usize];
                    let obj = regs.get(ins.b).clone();
                    let idx = regs.get(ins.c).clone();
                    let rhs = &proto.reg.consts[spec.const_idx as usize];
                    // Fast path: read-modify-write an in-bounds array element
                    // in place with a single arena access and component probe.
                    if let (Value::Object(id), Value::Integer(n)) = (&obj, &idx) {
                        let (id, n) = (*id, *n);
                        if let Some(o) = self.arena.get_mut(id) {
                            if !o.invalidated {
                                if let ObjectData::Native(store) = &mut o.data {
                                    if let Some(s) = store.find_mut::<crate::array::ArrayState>() {
                                        if n >= 0 && (n as usize) < s.items.len() {
                                            let slot = &mut s.items[n as usize];
                                            if let Some(new) = fast_binop(spec.op_code, slot, rhs) {
                                                *slot = new.clone();
                                                *regs.get_mut(ins.a as usize) = new;
                                                pc += 1;
                                                continue 'interp;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let old = dispatch_try!('interp, self.get_index(&obj, &idx));
                    let new = match fast_binop(spec.op_code, &old, rhs) {
                        Some(v) => v,
                        None => {
                            let rr = rhs.clone();
                            dispatch_try!(
                                'interp,
                                ops::binary(binop_from_code(spec.op_code), &old, &rr)
                            )
                        }
                    };
                    dispatch_try!('interp, self.set_index(&obj, &idx, new.clone()));
                    *regs.get_mut(ins.a as usize) = new;
                    pc += 1;
                }
                RegOp::LoadThisGetMember => {
                    let this_id = this_obj.unwrap_or(self.globals);
                    let name = &reg_names[ins.imm as usize];
                    let obj = Value::Object(this_id);
                    let v = match self.try_get_own_scalar(&obj, name) {
                        Some(v) => v,
                        None => dispatch_try!('interp, self.get_prop_value(&obj, name)),
                    };
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::ThisMemberBinReg => {
                    let this_id = this_obj.unwrap_or(self.globals);
                    let name = &reg_names[ins.imm as usize];
                    let rhs = regs.get(ins.b).clone();
                    // Fast path: read-modify-write an own scalar data slot in
                    // place with a single property-table probe.
                    if !self.is_prop_sticky(this_id, name)
                        && (self.call_missing.is_empty()
                            || !self.call_missing.contains(&this_id))
                    {
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if !o.invalidated {
                                if let Some(PropSlot::Data(v)) = o.props.get_mut(name.as_ref()) {
                                    if !matches!(v, Value::Object(_)) {
                                        if let Some(new) = fast_binop(ins.c, v, &rhs) {
                                            *v = new.clone();
                                            *regs.get_mut(ins.a as usize) = new;
                                            pc += 1;
                                            continue 'interp;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let obj = Value::Object(this_id);
                    let old = dispatch_try!('interp, self.get_prop_value(&obj, name));
                    let new = match fast_binop(ins.c, &old, &rhs) {
                        Some(v) => v,
                        None => dispatch_try!(
                            'interp,
                            ops::binary(binop_from_code(ins.c), &old, &rhs)
                        ),
                    };
                    if !self.try_set_own_scalar(&obj, name, new.clone()) {
                        dispatch_try!('interp, self.set_prop_value(&obj, name, new.clone()));
                    }
                    *regs.get_mut(ins.a as usize) = new;
                    pc += 1;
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
                    let fast = match (
                        ins.op,
                        regs.get(ins.b as usize),
                        regs.get(ins.c as usize),
                    ) {
                        (RegOp::Add, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x.wrapping_add(*y)))
                        }
                        (RegOp::Sub, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x.wrapping_sub(*y)))
                        }
                        (RegOp::Mul, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x.wrapping_mul(*y)))
                        }
                        (RegOp::BitAnd, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x & y))
                        }
                        (RegOp::BitOr, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x | y))
                        }
                        (RegOp::BitXor, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x ^ y))
                        }
                        (RegOp::Shl, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x.wrapping_shl((*y & 63) as u32)))
                        }
                        (RegOp::Shr, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(x.wrapping_shr((*y & 63) as u32)))
                        }
                        (RegOp::Ushr, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer(((*x as u64) >> ((*y & 63) as u32)) as i64))
                        }
                        (RegOp::StrictEq, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x == y) as i64))
                        }
                        (RegOp::StrictNeq, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x != y) as i64))
                        }
                        (RegOp::Lt, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x < y) as i64))
                        }
                        (RegOp::Le, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x <= y) as i64))
                        }
                        (RegOp::Gt, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x > y) as i64))
                        }
                        (RegOp::Ge, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((x >= y) as i64))
                        }
                        (RegOp::Eq, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((*x as f64 == *y as f64) as i64))
                        }
                        (RegOp::Neq, Value::Integer(x), Value::Integer(y)) => {
                            Some(Value::Integer((*x as f64 != *y as f64) as i64))
                        }
                        _ => None,
                    };
                    let r = match fast {
                        Some(v) => v,
                        None => {
                            let lhs = regs.get(ins.b as usize).clone();
                            let rhs = regs.get(ins.c as usize).clone();
                            if ins.op == RegOp::InstanceOf {
                                dispatch_try!('interp, self.instanceof_value(&lhs, &rhs))
                            } else {
                                dispatch_try!(
                                    'interp,
                                    ops::binary(regop_binop(ins.op), &lhs, &rhs)
                                )
                            }
                        }
                    };
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::Invalidate => {
                    let v = regs.get(ins.b).clone();
                    let r = dispatch_try!('interp, self.invalidate_value(v));
                    *regs.get_mut(ins.a as usize) = Value::bool(r);
                    pc += 1;
                }
                RegOp::TypeOfMember => {
                    let recv = regs.get(ins.b).clone();
                    let name = &reg_names[ins.imm as usize];
                    let r = match dispatch_try!('interp, self.lookup_member_exist(&recv, name)) {
                        Some(v) => Value::string(ops::type_of(&v)),
                        None => Value::string("undefined"),
                    };
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::TypeOfThisMember => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let r = match dispatch_try!('interp, self.lookup_this_member_exist(this_id, name)) {
                        Some(v) => Value::string(ops::type_of(&v)),
                        None => Value::string("undefined"),
                    };
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::TypeOfIndex => {
                    let idx = regs.get(ins.c).clone();
                    let recv = regs.get(ins.b).clone();
                    let r = match dispatch_try!('interp, self.lookup_index_exist(&recv, &idx)) {
                        Some(v) => Value::string(ops::type_of(&v)),
                        None => Value::string("undefined"),
                    };
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::SetMemberIgnore => {
                    let obj = regs.get(ins.b).clone();
                    let val = regs.get(ins.c).clone();
                    let name = &reg_names[ins.imm as usize];
                    dispatch_try!('interp, self.set_prop_ignore(&obj, name, val.clone()));
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::SetIndexIgnore => {
                    let val = regs.get(ins.imm as u16).clone();
                    let idx = regs.get(ins.c).clone();
                    let obj = regs.get(ins.b).clone();
                    let key = ops::to_string(&idx);
                    dispatch_try!('interp, self.set_prop_ignore(&obj, &key, val.clone()));
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::GetMemberIgnore => {
                    let recv = regs.get(ins.b).clone();
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let v = dispatch_try!('interp, self.raw_get_member(&recv, name, this_id));
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::GetIndexIgnore => {
                    let idx = regs.get(ins.c).clone();
                    let recv = regs.get(ins.b).clone();
                    let this_id = this_obj.unwrap_or(self.globals);
                    let v = dispatch_try!('interp, self.raw_get_index(&recv, &idx, this_id));
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::GetThisMemberIgnore => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let target = if this_id != self.globals
                        && dispatch_try!('interp, self.resolve_member(this_id, name)).is_none()
                    {
                        self.globals
                    } else {
                        this_id
                    };
                    let recv = Value::Object(target);
                    let v = dispatch_try!('interp, self.raw_get_member(&recv, name, this_id));
                    *regs.get_mut(ins.a as usize) = v;
                    pc += 1;
                }
                RegOp::StoreThisMemberIgnore => {
                    let name = &reg_names[ins.imm as usize];
                    let val = regs.get(ins.a as usize).clone();
                    let this_id = this_obj.unwrap_or(self.globals);
                    let obj = Value::Object(this_id);
                    dispatch_try!('interp, self.set_prop_ignore(&obj, name, val));
                    pc += 1;
                }
                RegOp::DefaultPropGet => {
                    let v = regs.get(ins.b).clone();
                    let this_id = this_obj.unwrap_or(self.globals);
                    let r = dispatch_try!('interp, self.default_prop_get_value(&v, this_id));
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::DefaultPropSet => {
                    let val = regs.get(ins.c).clone();
                    let target = regs.get(ins.b).clone();
                    let this_id = this_obj.unwrap_or(self.globals);
                    dispatch_try!('interp, self.default_prop_set_value(&target, this_id, val.clone()));
                    *regs.get_mut(ins.a as usize) = val;
                    pc += 1;
                }
                RegOp::IsValid => {
                    let v = regs.get(ins.b).clone();
                    let r = self.is_valid_value(&v);
                    *regs.get_mut(ins.a as usize) = Value::bool(r);
                    pc += 1;
                }
                RegOp::Eval => {
                    let v = regs.get(ins.b).clone();
                    let src = ops::to_string(&v);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let res = if src.is_empty() {
                        Value::Void
                    } else {
                        dispatch_try!('interp, self.eval_expression_with_this(&src, Some(this_id)))
                    };
                    *regs.get_mut(ins.a as usize) = res;
                    pc += 1;
                }
                RegOp::EvalVoid => {
                    let v = regs.get(ins.b).clone();
                    let src = ops::to_string(&v);
                    let this_id = this_obj.unwrap_or(self.globals);
                    if !src.is_empty() {
                        dispatch_try!('interp, self.eval_source_with_this(&src, Some(this_id)));
                    }
                    *regs.get_mut(ins.a as usize) = Value::Void;
                    pc += 1;
                }
                RegOp::InContextOf => {
                    let context = regs.get(ins.c).clone();
                    let callee = regs.get(ins.b).clone();
                    let r = self.bind_context(callee, context);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::DefineProperty => {
                    let pd = &proto.reg.prop_defs[ins.imm as usize];
                    let mut get = None;
                    if let Some(fi) = pd.getter {
                        let p = self.program.function(fi).ok_or_else(|| {
                            TjsThrow::error("internal error: bad property getter index")
                        })?;
                        let fo = FunctionObject {
                            code: FunctionCode::Reg(p),
                            this_obj: None,
                            super_class: super_class,
                            canonical: None,
                        };
                        let id = self.alloc_obj(ScriptObject::closure(fo));
                        get = Some(AccessorGetter::Script(id));
                    }
                    let mut set = None;
                    if let Some(fi) = pd.setter {
                        let p = self.program.function(fi).ok_or_else(|| {
                            TjsThrow::error("internal error: bad property setter index")
                        })?;
                        let fo = FunctionObject {
                            code: FunctionCode::Reg(p),
                            this_obj: None,
                            super_class: super_class,
                            canonical: None,
                        };
                        let id = self.alloc_obj(ScriptObject::closure(fo));
                        set = Some(AccessorSetter::Script(id));
                    }
                    // A self-bound `this` (e.g. `Layer.font` / `incontextof font`
                    // in PreRenderFontEx) stands for the underlying object; the
                    // property must be installed on (and run with) that object,
                    // not on the temporary self-bound wrapper.
                    let this_id = self.deref_self_bound(this_obj.unwrap_or(self.globals));
                    // Reference `property` declaration: the property context
                    // object carries no bound ObjThis; its getter/setter run
                    // with the receiver's objthis (TJSDefaultPropGet/Set).
                    // Binding it to the defining object breaks property
                    // objects that are later moved to another object (e.g.
                    // eval'd hook injection wrapping another object's prop).
                    // Property declarations capture the defining `this` as the
                    // property's ObjThis (reference TJSDefineProperty): getters
                    // run free identifiers (e.g. KAGEX `canContinue` getter
                    // calling `hasSuspendSaveData`) with that context.
                    let prop = self.new_property_object(get, set, Some(this_id));
                    if let Some(o) = self.arena.get_mut(this_id) {
                        o.props.insert(
                            pd.name.to_string(),
                            PropSlot::Data(Value::Object(prop)),
                        );
                    }
                    pc += 1;
                }
                RegOp::Jump => {
                    pc = ins.imm as usize;
                }
                RegOp::JumpIfFalseBinConst | RegOp::JumpIfTrueBinConst => {
                    let fast = fast_binop(
                        ins.b,
                        regs.get(ins.a),
                        &proto.reg.consts[ins.c as usize],
                    );
                    let r = match fast {
                        Some(v) => v,
                        None => {
                            let l = regs.get(ins.a).clone();
                            let rr = proto.reg.consts[ins.c as usize].clone();
                            dispatch_try!(
                                'interp,
                                ops::binary(binop_from_code(ins.b), &l, &rr)
                            )
                        }
                    };
                    let cond = fast_truthy(&r);
                    let take = if ins.op == RegOp::JumpIfTrueBinConst {
                        cond
                    } else {
                        !cond
                    };
                    if take {
                        pc = ins.imm as usize;
                    } else {
                        pc += 1;
                    }
                }
                RegOp::JumpIfFalseBinReg | RegOp::JumpIfTrueBinReg => {
                    let fast = fast_binop(ins.c, regs.get(ins.a), regs.get(ins.b));
                    let r = match fast {
                        Some(v) => v,
                        None => {
                            let l = regs.get(ins.a).clone();
                            let rr = regs.get(ins.b).clone();
                            dispatch_try!(
                                'interp,
                                ops::binary(binop_from_code(ins.c), &l, &rr)
                            )
                        }
                    };
                    let cond = fast_truthy(&r);
                    let take = if ins.op == RegOp::JumpIfTrueBinReg {
                        cond
                    } else {
                        !cond
                    };
                    if take {
                        pc = ins.imm as usize;
                    } else {
                        pc += 1;
                    }
                }
                RegOp::JumpIfFalse => {
                    if !fast_truthy(regs.get(ins.a as usize)) {
                        pc = ins.imm as usize;
                    } else {
                        pc += 1;
                    }
                }
                RegOp::JumpIfTrue => {
                    if fast_truthy(regs.get(ins.a as usize)) {
                        pc = ins.imm as usize;
                    } else {
                        pc += 1;
                    }
                }
                RegOp::Call => {
                    let callee = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let caller_this = self.caller_this();
                    let (r, writes) =
                        dispatch_try!('interp, self.call_value_out(callee, Some(caller_this), args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallOmit => {
                    let callee = regs.take(ins.b);
                    let args = call_args.clone();
                    let caller_this = self.caller_this();
                    let (r, writes) =
                        dispatch_try!('interp, self.call_value_out(callee, Some(caller_this), args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let callee = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let caller_this = self.caller_this();
                    let (r, writes) =
                        dispatch_try!('interp, self.call_value_out(callee, Some(caller_this), args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallVoid => {
                    let callee = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let caller_this = self.caller_this();
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_value_out_ex(callee, Some(caller_this), args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallVoidOmit => {
                    let callee = regs.take(ins.b);
                    let args = call_args.clone();
                    let caller_this = self.caller_this();
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_value_out_ex(callee, Some(caller_this), args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallVoidArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let callee = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let caller_this = self.caller_this();
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_value_out_ex(callee, Some(caller_this), args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallMethod => {
                    let name = &reg_names[ins.imm as usize];
                    if let Value::Object(recv_id) = regs.get(ins.b) {
                        let recv_id = *recv_id;
                        if let Some((fid, fproto, bound, sup)) =
                            self.member_reg_closure_target(recv_id, name)
                        {
                            let call_this = bound.or(Some(recv_id));
                            let r = dispatch_try!(
                                'interp,
                                self.invoke_reg_args(
                                    &fproto,
                                    call_this,
                                    sup,
                                    regs.regs,
                                    ins.b as usize + 1,
                                    ins.c as usize,
                                    Some(fid)
                                )
                            );
                            *regs.get_mut(ins.a as usize) = r;
                            pc += 1;
                            continue 'interp;
                        }
                    }
                    let recv = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let (r, writes) = dispatch_try!('interp, self.call_method_out(recv, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallMethodOmit => {
                    let recv = regs.take(ins.b);
                    let args = call_args.clone();
                    let name = &reg_names[ins.imm as usize];
                    let (r, writes) = dispatch_try!('interp, self.call_method_out(recv, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallMethodArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let recv = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = &reg_names[spec.name_idx as usize];
                    let (r, writes) = dispatch_try!('interp, self.call_method_out(recv, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallMethodVoid => {
                    let name = &reg_names[ins.imm as usize];
                    if let Value::Object(recv_id) = regs.get(ins.b) {
                        let recv_id = *recv_id;
                        if let Some((fid, fproto, bound, sup)) =
                            self.member_reg_closure_target(recv_id, name)
                        {
                            let call_this = bound.or(Some(recv_id));
                            dispatch_try!(
                                'interp,
                                self.invoke_reg_args(
                                    &fproto,
                                    call_this,
                                    sup,
                                    regs.regs,
                                    ins.b as usize + 1,
                                    ins.c as usize,
                                    Some(fid)
                                )
                            );
                            pc += 1;
                            continue 'interp;
                        }
                    }
                    let recv = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let (_, writes) =
                        dispatch_try!('interp, self.call_method_out_ex(recv, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallMethodVoidOmit => {
                    let recv = regs.take(ins.b);
                    let args = call_args.clone();
                    let name = &reg_names[ins.imm as usize];
                    let (_, writes) =
                        dispatch_try!('interp, self.call_method_out_ex(recv, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallMethodVoidArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let recv = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = &reg_names[spec.name_idx as usize];
                    let (_, writes) =
                        dispatch_try!('interp, self.call_method_out_ex(recv, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallThisMethod => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    if let Some((fid, fproto, bound, sup)) =
                        self.this_reg_closure_target(this_id, name)
                    {
                        let call_this = bound.or(Some(this_id));
                        let r = dispatch_try!(
                            'interp,
                            self.invoke_reg_args(
                                &fproto,
                                call_this,
                                sup,
                                regs.regs,
                                ins.b as usize,
                                ins.c as usize,
                                Some(fid)
                            )
                        );
                        *regs.get_mut(ins.a as usize) = r;
                        pc += 1;
                        continue 'interp;
                    }
                    let args = take_args_start(self, regs.regs, ins.b, ins.c);
                    let (r, writes) = dispatch_try!('interp, self.call_this_method_out(this_id, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallThisMethodOmit => {
                    let args = call_args.clone();
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let (r, writes) = dispatch_try!('interp, self.call_this_method_out(this_id, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallThisMethodArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = &reg_names[spec.name_idx as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let (r, writes) = dispatch_try!('interp, self.call_this_method_out(this_id, name, args));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallThisMethodVoid => {
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    if let Some((fid, fproto, bound, sup)) =
                        self.this_reg_closure_target(this_id, name)
                    {
                        let call_this = bound.or(Some(this_id));
                        dispatch_try!(
                            'interp,
                            self.invoke_reg_args(
                                &fproto,
                                call_this,
                                sup,
                                regs.regs,
                                ins.b as usize,
                                ins.c as usize,
                                Some(fid)
                            )
                        );
                        pc += 1;
                        continue 'interp;
                    }
                    let args = take_args_start(self, regs.regs, ins.b, ins.c);
                    let (_, writes) =
                        dispatch_try!('interp, self.call_this_method_out_ex(this_id, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallThisMethodVoidOmit => {
                    let args = call_args.clone();
                    let name = &reg_names[ins.imm as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let (_, writes) =
                        dispatch_try!('interp, self.call_this_method_out_ex(this_id, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallThisMethodVoidArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = &reg_names[spec.name_idx as usize];
                    let this_id = this_obj.unwrap_or(self.globals);
                    let (_, writes) =
                        dispatch_try!('interp, self.call_this_method_out_ex(this_id, name, args, false));
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallSuperMethod => {
                    let key = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (r, writes) = dispatch_try!('interp, 
                        self.call_super_method_out(sup, this_id, &name, args)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallSuperMethodOmit => {
                    let key = regs.take(ins.b);
                    let args = call_args.clone();
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (r, writes) = dispatch_try!('interp, 
                        self.call_super_method_out(sup, this_id, &name, args)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallSuperMethodArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let key = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (r, writes) = dispatch_try!('interp, 
                        self.call_super_method_out(sup, this_id, &name, args)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::CallSuperMethodVoid => {
                    let key = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_super_method_out_ex(sup, this_id, &name, args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallSuperMethodVoidOmit => {
                    let key = regs.take(ins.b);
                    let args = call_args.clone();
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_super_method_out_ex(sup, this_id, &name, args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::CallSuperMethodVoidArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let key = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let name = ops::to_string(&key);
                    let this_id = this_obj.unwrap_or(self.globals);
                    let sup = dispatch_try!('interp, frame
                        .super_class
                        .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class")));
                    let (_, writes) = dispatch_try!('interp, 
                        self.call_super_method_out_ex(sup, this_id, &name, args, false)
                    );
                    apply_out_writes(proto, pc as u32, regs.regs, writes);
                    pc += 1;
                }
                RegOp::New => {
                    let callee = regs.take(ins.b);
                    let args = take_args_start(self, regs.regs, ins.b + 1, ins.c);
                    let r = dispatch_try!('interp, self.new_value(callee, args));
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::NewOmit => {
                    let callee = regs.take(ins.b);
                    let args = call_args.clone();
                    let r = dispatch_try!('interp, self.new_value(callee, args));
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::NewArgs => {
                    let spec = &proto.reg.call_specs[ins.imm as usize];
                    let callee = regs.take(ins.b);
                    let args = take_args_spec(
                        self,
                        regs.regs,
                        ins.b + 1,
                        spec,
                        unnamed_rest_base,
                        call_args.as_slice(),
                    );
                    let r = dispatch_try!('interp, self.new_value(callee, args));
                    *regs.get_mut(ins.a as usize) = r;
                    pc += 1;
                }
                RegOp::Return => {
                    let v = regs.get(ins.a).clone();
                    return Ok(v);
                }
                RegOp::ReturnVoid => {
                    return Ok(Value::Void);
                }
                RegOp::Throw => {
                    let v = regs.get(ins.a).clone();
                    let t = TjsThrow::from_value(v);
                    pc = self.dispatch_throw(proto, pc, try_stack, regs.regs, t)?;
                }
                RegOp::PushTry => {
                    try_stack.push(ins.imm as usize);
                    pc += 1;
                }
                RegOp::PopTry => {
                    try_stack.pop();
                    pc += 1;
                }
                RegOp::MakeClosure => {
                    let proto_idx = ins.imm;
                    let target = self.program.function(proto_idx).ok_or_else(|| {
                        TjsThrow::error("internal error: bad function index")
                    })?;
                    let mut pushed = false;
                    if let Some(self_id) = closure_self {
                        let host = self.raw_host(self_id);
                        let outer_proto = match self.arena.get(host).map(|o| &o.data) {
                            Some(ObjectData::Closure(fo)) => match &fo.code {
                                FunctionCode::Reg(p) => Some(p.clone()),
                                FunctionCode::Legacy(_) => None,
                            },
                            _ => None,
                        };
                        if let Some(outer) = outer_proto {
                            if let Some((name, _)) =
                                outer.nested_decls.iter().find(|(_, fi)| *fi == proto_idx)
                            {
                                if let Some(PropSlot::Data(Value::Object(child))) =
                                    self.arena.get(host).and_then(|o| o.props.get(name))
                                {
                                    *regs.get_mut(ins.a as usize) = Value::Object(*child);
                                    pushed = true;
                                }
                            }
                        }
                    }
                    if !pushed {
                        let id = self.make_stack_closure(target, super_class);
                        *regs.get_mut(ins.a as usize) = Value::Object(id);
                    }
                    pc += 1;
                }
                RegOp::MakeClass => {
                    let tpl = dispatch_try!('interp, self.class_template(ins.imm));
                    let base_count = ins.b as usize;
                    let mut bases: Vec<ObjId> = Vec::with_capacity(base_count);
                    let base_start = ins.a as usize + 1;
                    for i in 0..base_count {
                        let v = regs.take((base_start + i) as u16);
                        match v {
                            Value::Object(id) => bases.push(id),
                            _ => {
                                let t = TjsThrow::error(format!(
                                    "the expression after 'extends' must evaluate to an object (class {})",
                                    tpl.name
                                ));
                                dispatch_try!('interp, Err::<(), TjsThrow>(t));
                                continue;
                            }
                        }
                    }
                    let id = dispatch_try!('interp, self.build_class_object(&tpl, bases));
                    *regs.get_mut(ins.a as usize) = Value::Object(id);
                    pc += 1;
                }
                RegOp::MakeClassDeferred => {
                    let tpl = dispatch_try!('interp, self.class_template(ins.imm));
                    let id = dispatch_try!('interp, self.build_class_object(&tpl, Vec::new()));
                    *regs.get_mut(ins.a as usize) = Value::Object(id);
                    pc += 1;
                }
                RegOp::BindClassBases => {
                    let count = ins.b as usize;
                    let base_start = ins.a as usize + 1;
                    let mut bases: Vec<ObjId> = Vec::with_capacity(count);
                    for i in 0..count {
                        let v = regs.take((base_start + i) as u16);
                        match v {
                            Value::Object(id) => bases.push(id),
                            _ => {
                                let t = TjsThrow::error(
                                    "the expression after 'extends' must evaluate to an object",
                                );
                                dispatch_try!('interp, Err::<(), TjsThrow>(t));
                                continue;
                            }
                        }
                    }
                    let class = regs.take(ins.a);
                    let Value::Object(cid) = class else {
                        let t = TjsThrow::error(
                            "cannot bind base classes: value is not a class object",
                        );
                        dispatch_try!('interp, Err::<(), TjsThrow>(t));
                        continue;
                    };
                    dispatch_try!('interp, self.bind_class_bases(cid, bases));
                    *regs.get_mut(ins.a as usize) = Value::Object(cid);
                    pc += 1;
                }
            }
        }
    }

    /// Route a thrown value to the innermost try handler covering the current
    /// pc, or return it to the caller when unhandled.
    pub(super) fn dispatch_throw(
        &mut self,
        proto: &FunctionProto,
        pc: usize,
        try_stack: &mut Vec<usize>,
        regs: &mut [Value],
        throw: TjsThrow,
    ) -> Result<usize, TjsThrow> {
        while let Some(hi) = try_stack.pop() {
            let h = &proto.handlers[hi];
            if pc >= h.start as usize && pc < h.end as usize {
                let caught = if throw.is_explicit() || matches!(throw.value(), Value::Object(_)) {
                    throw.value().clone()
                } else {
                    let msg = throw.message();
                    let trace = throw.trace_string();
                    Value::Object(crate::exception::new_exception_object(self, &msg, &trace))
                };
                let reg = proto
                    .reg
                    .catch_regs
                    .get(hi)
                    .copied()
                    .unwrap_or(0) as usize;
                if let Some(slot) = regs.get_mut(reg) {
                    *slot = caught;
                }
                return Ok(h.catch as usize);
            }
        }
        Err(throw)
    }

    #[inline(always)]
    fn try_get_own_scalar(&self, obj: &Value, name: &str) -> Option<Value> {
        let Value::Object(id) = obj else {
            return None;
        };
        let o = self.arena.get(*id)?;
        if o.invalidated {
            return None;
        }
        match o.props.get(name) {
            Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_)) => Some(v.clone()),
            _ => None,
        }
    }

    #[inline(always)]
    fn try_set_own_scalar(&mut self, obj: &Value, name: &str, val: Value) -> bool {
        let Value::Object(id) = obj else {
            return false;
        };
        let id = *id;
        if self.is_prop_sticky(id, name) {
            return false;
        }
        if !self.call_missing.is_empty() && self.call_missing.contains(&id) {
            return false;
        }
        let Some(o) = self.arena.get_mut(id) else {
            return false;
        };
        if o.invalidated {
            return false;
        }
        if let Some(slot) = o.props.get_mut(name) {
            match slot {
                PropSlot::Data(v) if !matches!(v, Value::Object(_)) => {
                    *v = val;
                    return true;
                }
                PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                    *slot = PropSlot::Data(val);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn delete_member(&mut self, target: &Value, name: &str) -> bool {
        let Value::Object(id) = target else {
            return false;
        };
        if self.ensure_valid(*id).is_err() {
            return false;
        }
        match self.arena.get_mut(*id) {
            Some(o) => o.props.remove(name).is_some(),
            None => false,
        }
    }

    pub(super) fn delete_index(&mut self, target: &Value, idx: &Value) -> Result<bool, TjsThrow> {
        let Value::Object(id) = target else {
            return Ok(false);
        };
        if self.ensure_valid(*id).is_err() {
            return Ok(false);
        }
        if let Some(f) = self.find_class_ops(*id, |o| o.delete_index) {
            return f(self, *id, idx);
        }
        let key = ops::to_string(idx);
        Ok(self
            .arena
            .get_mut(*id)
            .map(|o| o.props.remove(&key).is_some())
            .unwrap_or(false))
    }

    pub(crate) fn is_valid_value(&self, v: &Value) -> bool {
        match v {
            Value::Object(id) => self
                .arena
                .get(*id)
                .map(|o| !o.invalidated)
                .unwrap_or(false),
            _ => true,
        }
    }

    /// Public invalidation entry-point used by the runtime (native Window close).
    pub fn invalidate(&mut self, v: Value) -> Result<bool, TjsThrow> {
        self.invalidate_value(v)
    }

    pub(crate) fn invalidate_value(&mut self, v: Value) -> Result<bool, TjsThrow> {
        let Value::Object(id) = v else {
            return Ok(false);
        };
        let (already, invalidating) = match self.arena.get(id) {
            Some(o) => (o.invalidated, o.invalidating),
            None => return Ok(false),
        };
        if already {
            return Ok(false);
        }
        if invalidating {
            return Ok(true);
        }
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidating = true;
        }
        let result = (|| -> Result<(), TjsThrow> {
            if let Some(hit) = self.resolve_member(id, "finalize")? {
                let f = self.member_get(id, hit)?;
                if !matches!(f, Value::Void) {
                    self.dict_global_fallback += 1;
                    let r = self.call_value(f, Some(id), Vec::new());
                    self.dict_global_fallback -= 1;
                    r?;
                }
            }
            let native_finalizers: Vec<fn(&mut Vm, ObjId)> = match self.arena.get(id) {
                Some(o) => match &o.data {
                    ObjectData::Native(store) => store
                        .components
                        .iter()
                        .filter_map(|c| c.class.finalize)
                        .collect(),
                    _ => Vec::new(),
                },
                None => Vec::new(),
            };
            for f in native_finalizers {
                f(self, id);
            }
            Ok(())
        })();
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidating = false;
        }
        result?;
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidated = true;
            o.props.clear();
            o.bound = None;
            if matches!(o.data, ObjectData::Native(_)) {
                o.data = ObjectData::None;
            }
        }
        Ok(true)
    }

    pub(super) fn bind_context(&mut self, callee: Value, context: Value) -> Value {
        let fid = match callee {
            Value::Object(id) => id,
            other => return other,
        };
        let this_obj = match context {
            Value::Object(cid) => Some(cid),
            _ => None,
        };
        if self.is_property_object(fid) {
            return self.bind_property_this(fid, this_obj);
        }
        let new_obj = match self.arena.get(fid).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => {
                let mut fo = fo.clone();
                if fo.canonical.is_none() {
                    fo.canonical = Some(fid);
                }
                fo.this_obj = this_obj;
                ScriptObject::closure(fo)
            }
            Some(ObjectData::Class(cd)) => {
                let mut cd = cd.clone();
                if cd.canonical.is_none() {
                    cd.canonical = Some(fid);
                }
                cd.this_obj = this_obj;
                ScriptObject::class(*cd)
            }
            Some(ObjectData::NativeFunction { func, .. }) => {
                ScriptObject::native_function(*func, this_obj)
            }
            _ => return Value::Object(fid),
        };
        let nid = self.alloc_obj(new_obj);
        Value::Object(nid)
    }
}