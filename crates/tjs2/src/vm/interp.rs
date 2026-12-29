//! Bytecode interpreter: frame execution, opcodes and helper routines.

use super::*;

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
        args: Vec<Value>,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let mut frame = self.frame_pool.pop().unwrap_or_else(|| Frame {
            pc: 0,
            stack: Vec::with_capacity(8),
            locals: Vec::new(),
            this_obj: None,
            super_class: None,
            try_stack: Vec::new(),
            call_args: Vec::new(),
            unnamed_rest_base: 0,
            closure_self: None,
            ret: None,
        });
        frame.pc = 0;
        frame.stack.clear();
        frame.try_stack.clear();
        frame.ret = None;
        frame.locals.clear();
        let nlocals = proto.local_count as usize;
        if frame.locals.capacity() < nlocals {
            frame.locals.reserve(nlocals);
        }
        frame.locals.resize(nlocals, Value::Void);
        let nparams = proto.params.len().min(nlocals);
        for i in 0..nparams {
            if let Some(a) = args.get(i) {
                frame.locals[i] = a.clone();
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
            if let Some(slot) = frame.locals.get_mut(cp as usize) {
                *slot = Value::Object(arr);
            }
        }
        frame.this_obj = this_obj;
        frame.super_class = super_class;
        frame.unnamed_rest_base = proto.unnamed_rest_base;
        frame.closure_self = closure_self;
        frame.call_args = args;
        let this_id = this_obj.unwrap_or(self.globals);
        self.current_this.push(this_id);
        self.trace_stack.push(TraceFrame::Proto(proto.clone()));
        let result = self.run_frame(proto, &mut frame);
        self.trace_stack.pop();
        self.current_this.pop();
        // Recycle the frame's heap buffers for the next call.
        frame.stack.clear();
        frame.locals.clear();
        frame.try_stack.clear();
        frame.this_obj = None;
        frame.super_class = None;
        frame.closure_self = None;
        frame.ret = None;
        if frame.call_args.capacity() <= 32 && self.arg_pool.len() < 64 {
            let mut a = std::mem::take(&mut frame.call_args);
            a.clear();
            self.arg_pool.push(a);
        } else {
            frame.call_args.clear();
        }
        self.frame_pool.push(frame);
        result
    }

    /// Enable the TJS2 "missing" member hook on `id`.
    pub fn enable_call_missing(&mut self, id: ObjId) {
        self.call_missing.insert(id);
    }

    /// Native-code default property assignment (`*obj = val`); lets custom
    /// `missing` hooks return a value through the property proxy object.
    pub fn set_default_prop(
        &mut self,
        target: &Value,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        self.default_prop_set_value(target, caller_this, val)
    }

    /// Current script stack trace (Scripts.getTraceString semantics).
    pub fn get_trace_string(&self, limit: i64) -> String {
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

    pub(super) fn run_frame(&mut self, proto: &Rc<FunctionProto>, frame: &mut Frame) -> Result<Value, TjsThrow> {
        #[inline(always)]
        fn stack_pop(stack: &mut Vec<Value>) -> Result<Value, TjsThrow> {
            stack
                .pop()
                .ok_or_else(|| TjsThrow::error("internal error: operand stack underflow"))
        }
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
        loop {
            if frame.pc >= proto.code.len() {
                return Ok(Value::Void);
            }
            let op = &proto.code[frame.pc];
            // Fast inline dispatch for the most frequent simple instructions:
            // avoids the call/Result round-trip of exec_op in tight loops.
            match op {
                Op::ConstInt(v) => {
                    frame.stack.push(Value::Integer(*v));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstReal(v) => {
                    frame.stack.push(Value::Real(*v));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstStr(s) => {
                    frame.stack.push(Value::String(s.clone()));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstVoid => {
                    frame.stack.push(Value::Void);
                    frame.pc += 1;
                    continue;
                }
                Op::ConstNull => {
                    frame.stack.push(Value::Null);
                    frame.pc += 1;
                    continue;
                }
                Op::Pop => {
                    stack_pop(&mut frame.stack)?;
                    frame.pc += 1;
                    continue;
                }
                Op::Dup => {
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::LoadLocal(slot) => {
                    let v = frame
                        .locals
                        .get(*slot as usize)
                        .cloned()
                        .unwrap_or(Value::Void);
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::StoreLocal(slot) => {
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    let idx = *slot as usize;
                    if idx >= frame.locals.len() {
                        frame.locals.resize(idx + 1, Value::Void);
                    }
                    frame.locals[idx] = v;
                    frame.pc += 1;
                    continue;
                }
                Op::LoadThis => {
                    let this_id = frame.this_id(self.globals);
                    frame.stack.push(Value::Object(this_id));
                    frame.pc += 1;
                    continue;
                }
                Op::LoadGlobal => {
                    frame.stack.push(Value::Object(self.globals));
                    frame.pc += 1;
                    continue;
                }
                Op::Jump(target) => {
                    frame.pc = *target as usize;
                    continue;
                }
                Op::JumpIfFalse(target) => {
                    let v = stack_pop(&mut frame.stack)?;
                    if !fast_truthy(&v) {
                        frame.pc = *target as usize;
                    } else {
                        frame.pc += 1;
                    }
                    continue;
                }
                Op::JumpIfTrue(target) => {
                    let v = stack_pop(&mut frame.stack)?;
                    if fast_truthy(&v) {
                        frame.pc = *target as usize;
                    } else {
                        frame.pc += 1;
                    }
                    continue;
                }
                Op::Binary(bop) => {
                    let b = stack_pop(&mut frame.stack)?;
                    let a = stack_pop(&mut frame.stack)?;
                    let r = match (*bop, &a, &b) {
                        (BinOp::Add, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_add(*y))
                        }
                        (BinOp::Sub, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_sub(*y))
                        }
                        (BinOp::Mul, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_mul(*y))
                        }
                        (BinOp::BitAnd, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x & y)
                        }
                        (BinOp::BitOr, Value::Integer(x), Value::Integer(y)) => Value::Integer(x | y),
                        (BinOp::BitXor, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x ^ y)
                        }
                        (BinOp::Shl, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_shl((*y & 63) as u32))
                        }
                        (BinOp::Shr, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_shr((*y & 63) as u32))
                        }
                        (BinOp::Ushr, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(((*x as u64) >> ((*y & 63) as u32)) as i64)
                        }
                        (BinOp::StrictEq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x == y) as i64)
                        }
                        (BinOp::StrictNeq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x != y) as i64)
                        }
                        (BinOp::Lt, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x < y) as i64)
                        }
                        (BinOp::Le, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x <= y) as i64)
                        }
                        (BinOp::Gt, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x > y) as i64)
                        }
                        (BinOp::Ge, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x >= y) as i64)
                        }
                        (BinOp::Eq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((*x as f64 == *y as f64) as i64)
                        }
                        (BinOp::Neq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((*x as f64 != *y as f64) as i64)
                        }
                        (BinOp::InstanceOf, _, _) => match self.instanceof_value(&a, &b) {
                            Ok(v) => v,
                            Err(throw) => {
                                self.dispatch_throw(proto, frame, throw)?;
                                continue;
                            }
                        },
                        _ => match ops::binary(*bop, &a, &b) {
                            Ok(v) => v,
                            Err(throw) => {
                                self.dispatch_throw(proto, frame, throw)?;
                                continue;
                            }
                        },
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Unary(uop) => {
                    let v = stack_pop(&mut frame.stack)?;
                    let r = match (uop, &v) {
                        (UnOp::Neg, Value::Integer(i)) => Value::Integer(i.wrapping_neg()),
                        (UnOp::Not, _) => Value::Integer(if fast_truthy(&v) { 0 } else { 1 }),
                        (UnOp::ToInt, Value::Integer(i)) => Value::Integer(*i),
                        (UnOp::ToNumber, Value::Integer(i)) => Value::Integer(*i),
                        _ => ops::unary(*uop, &v),
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Return => {
                    let v = frame.stack.pop().unwrap_or(Value::Void);
                    frame.ret = Some(v);
                    return Ok(frame.ret.take().unwrap_or(Value::Void));
                }
                Op::LoadThisMember(name) => {
                    let this_id = frame.this_id(self.globals);
                    let fast = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => match o.props.get(name) {
                            Some(PropSlot::Data(v)) if self.fast_member_readable(v) => {
                                Some(v.clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let v = match fast {
                        Some(v) => v,
                        None => match self.get_this_member(this_id, name) {
                            Ok(v) => v,
                            Err(t) => {
                                self.dispatch_throw(proto, frame, t)?;
                                continue;
                            }
                        },
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::StoreThisMember(name) => {
                    let this_id = frame.this_id(self.globals);
                    let fast_scalar = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => matches!(
                            o.props.get(name),
                            Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_))
                        ),
                        _ => false,
                    };
                    if fast_scalar {
                        let v = frame
                            .stack
                            .last()
                            .cloned()
                            .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if let Some(PropSlot::Data(dv)) = o.props.get_mut(name) {
                                *dv = v;
                            }
                        }
                        frame.pc += 1;
                        continue;
                    }
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    let globals = self.globals;
                    let target = match self.resolve_member(this_id, name) {
                        Ok(Some(_)) => this_id,
                        Ok(None) => {
                            if this_id != globals {
                                match self.resolve_member(globals, name) {
                                    Ok(Some(_)) => globals,
                                    Ok(None) => {
                                        let t = TjsThrow::error(format!(
                                            "Member \"{}\" does not exist",
                                            name
                                        ));
                                        self.dispatch_throw(proto, frame, t)?;
                                        continue;
                                    }
                                    Err(t) => {
                                        self.dispatch_throw(proto, frame, t)?;
                                        continue;
                                    }
                                }
                            } else {
                                let t =
                                    TjsThrow::error(format!("Member \"{}\" does not exist", name));
                                self.dispatch_throw(proto, frame, t)?;
                                continue;
                            }
                        }
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    if let Err(t) = self.set_on_object(target, name, v) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.pc += 1;
                    continue;
                }
                Op::GetMember(name) => {
                    let recv = stack_pop(&mut frame.stack)?;
                    let v = match self.get_prop_value(&recv, name) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::SetMember(name) => {
                    let val = stack_pop(&mut frame.stack)?;
                    let obj = stack_pop(&mut frame.stack)?;
                    if let Err(t) = self.set_prop_value(&obj, name, val.clone()) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.stack.push(val);
                    frame.pc += 1;
                    continue;
                }
                Op::GetIndex => {
                    let idx = stack_pop(&mut frame.stack)?;
                    let recv = stack_pop(&mut frame.stack)?;
                    let v = match self.get_index(&recv, &idx) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::SetIndex => {
                    let val = stack_pop(&mut frame.stack)?;
                    let idx = stack_pop(&mut frame.stack)?;
                    let recv = stack_pop(&mut frame.stack)?;
                    if let Err(t) = self.set_index(&recv, &idx, val.clone()) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.stack.push(val);
                    frame.pc += 1;
                    continue;
                }
                Op::Call(argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let callee = stack_pop(&mut frame.stack)?;
                    let caller_this = self.caller_this();
                    let (r, writes) = match self.call_value_out(callee, Some(caller_this), args) {
                        Ok(r) => r,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let pc = frame.pc as u32;
                    apply_out_writes(proto, pc, frame, writes);
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::CallMethod(name, argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let recv = stack_pop(&mut frame.stack)?;
                    let (r, writes) = match self.call_method_out(recv, name, args) {
                        Ok(r) => r,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let pc = frame.pc as u32;
                    apply_out_writes(proto, pc, frame, writes);
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::CallThisMethod(name, argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let this_id = frame.this_id(self.globals);
                    let (r, writes) = match self.call_this_method_out(this_id, name, args) {
                        Ok(r) => r,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let pc = frame.pc as u32;
                    apply_out_writes(proto, pc, frame, writes);
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::New(argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let callee = stack_pop(&mut frame.stack)?;
                    let r = match self.new_value(callee, args) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Throw => {
                    let v = stack_pop(&mut frame.stack)?;
                    let t = TjsThrow::from_value(v);
                    self.dispatch_throw(proto, frame, t)?;
                    continue;
                }
                Op::PushTry(idx) => {
                    frame.try_stack.push(*idx as usize);
                    frame.pc += 1;
                    continue;
                }
                Op::PopTry => {
                    frame.try_stack.pop();
                    frame.pc += 1;
                    continue;
                }
                _ => {}
            }
            match self.exec_op(proto, frame, op) {
                Ok(Flow::Next) => frame.pc += 1,
                Ok(Flow::Jump(target)) => frame.pc = target as usize,
                Ok(Flow::Return) => return Ok(frame.ret.take().unwrap_or(Value::Void)),
                Err(throw) => {
                    self.dispatch_throw(proto, frame, throw)?;
                }
            }
        }
    }

    /// Route a thrown value to the innermost try handler covering the current
    /// pc, or return it to the caller when unhandled.
    pub(super) fn dispatch_throw(
        &mut self,
        proto: &FunctionProto,
        frame: &mut Frame,
        throw: TjsThrow,
    ) -> Result<(), TjsThrow> {
        while let Some(hi) = frame.try_stack.pop() {
            let h = &proto.handlers[hi];
            if frame.pc >= h.start as usize && frame.pc < h.end as usize {
                // Native / VM errors are delivered as Exception objects (with
                // message/trace); values explicitly thrown stay untouched.
                let caught = if throw.is_explicit() || matches!(throw.value(), Value::Object(_)) {
                    throw.value().clone()
                } else {
                    let msg = throw.message();
                    let trace = throw.trace_string();
                    Value::Object(crate::exception::new_exception_object(self, &msg, &trace))
                };
                frame.stack.push(caught);
                frame.pc = h.catch as usize;
                return Ok(());
            }
        }
        Err(throw)
    }

    pub(super) fn exec_op(
        &mut self,
        proto: &FunctionProto,
        frame: &mut Frame,
        op: &Op,
    ) -> Result<Flow, TjsThrow> {
        match op {
            Op::ConstInt(v) => frame.stack.push(Value::Integer(*v)),
            Op::ConstReal(v) => frame.stack.push(Value::Real(*v)),
            Op::ConstStr(s) => frame.stack.push(Value::String(s.clone())),
            Op::ConstOctet(b) => frame.stack.push(Value::Octet(b.clone())),
            Op::ConstVoid => frame.stack.push(Value::Void),
            Op::ConstNull => frame.stack.push(Value::Null),

            Op::Pop => {
                pop(&mut frame.stack)?;
            }
            Op::Dup => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                frame.stack.push(v);
            }
            Op::Pick(n) => {
                let len = frame.stack.len();
                let idx = len
                    .checked_sub(1 + *n as usize)
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let v = frame.stack[idx].clone();
                frame.stack.push(v);
            }

            Op::LoadLocal(slot) => {
                let v = frame
                    .locals
                    .get(*slot as usize)
                    .cloned()
                    .unwrap_or(Value::Void);
                frame.stack.push(v);
            }
            Op::StoreLocal(slot) => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let idx = *slot as usize;
                if idx >= frame.locals.len() {
                    frame.locals.resize(idx + 1, Value::Void);
                }
                frame.locals[idx] = v;
            }
            Op::LoadThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let v = self.get_this_member(this_id, name)?;
                frame.stack.push(v);
            }
            Op::StoreThisMember(name) => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let this_id = frame.this_id(self.globals);
                if let Some(o) = self.arena.get_mut(this_id) {
                    if !o.invalidated {
                        if let Some(slot) = o.props.get_mut(name) {
                            if let PropSlot::Data(dv) = slot {
                                if !matches!(dv, Value::Object(_)) {
                                    *dv = v;
                                    return Ok(Flow::Next);
                                }
                            }
                        }
                    }
                }
                let globals = self.globals;
                let target = if self.resolve_member(this_id, name)?.is_some() {
                    this_id
                } else if this_id != globals && self.resolve_member(globals, name)?.is_some() {
                    globals
                } else {
                    return Err(TjsThrow::error(format!(
                        "Member \"{}\" does not exist",
                        name
                    )));
                };
                self.set_on_object(target, name, v)?;
            }
            Op::LoadThis => {
                let this_id = frame.this_id(self.globals);
                frame.stack.push(Value::Object(this_id));
            }
            Op::LoadGlobal => {
                frame.stack.push(Value::Object(self.globals));
            }
            Op::LoadSuper => {
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                frame.stack.push(Value::Object(sup));
            }
            Op::GetSuperMember => {
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let v = match self.resolve_member(sup, &name)? {
                    // Resolve through the super class object so class members
                    // stay unbound (ObjThis == NULL): `var c = super[name]; c(...)`
                    // must invoke on the caller's `this`, not capture the
                    // instance that performed the lookup (KAG's BaseConductor
                    // caches `super[clsnames[pos]]` as SuperConstructor).
                    Some(hit) => self.member_get(sup, hit)?,
                    // Plain instance fields live on the receiver, not on the
                    // class object; fall back to the receiver for `super.field`.
                    None => self.get_prop_value(&Value::Object(this_id), &name)?,
                };
                frame.stack.push(v);
            }
            Op::SetSuperMember => {
                let val = pop(&mut frame.stack)?;
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let mut setter = None;
                if let Some(hit) = self.resolve_member(sup, &name)? {
                    if let PropSlot::Accessor { set, .. } = hit.slot {
                        setter = Some(set);
                    }
                }
                if let Some(set) = setter {
                    self.call_setter(this_id, set, val.clone(), &name)?;
                } else {
                    self.set_on_object(this_id, &name, val.clone())?;
                }
                frame.stack.push(val);
            }

            Op::GetMember(name) => {
                let recv = pop(&mut frame.stack)?;
                let v = self.get_prop_value(&recv, name)?;
                frame.stack.push(v);
            }
            Op::SetMember(name) => {
                let val = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                self.set_prop_value(&obj, name, val.clone())?;
                frame.stack.push(val);
            }
            Op::GetIndex => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let v = self.get_index(&recv, &idx)?;
                frame.stack.push(v);
            }
            Op::SetIndex => {
                let val = pop(&mut frame.stack)?;
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                self.set_index(&recv, &idx, val.clone())?;
                frame.stack.push(val);
            }
            Op::DeleteMember(name) => {
                let obj = pop(&mut frame.stack)?;
                let deleted = self.delete_member(&obj, name);
                frame.stack.push(Value::bool(deleted));
            }
            Op::DeleteIndex => {
                let idx = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                let deleted = self.delete_index(&obj, &idx)?;
                frame.stack.push(Value::bool(deleted));
            }
            Op::DeleteThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let globals = self.globals;
                let mut deleted = false;
                if let Some(o) = self.arena.get_mut(this_id) {
                    deleted = o.props.remove(name).is_some();
                }
                if !deleted && this_id != globals {
                    if let Some(o) = self.arena.get_mut(globals) {
                        deleted = o.props.remove(name).is_some();
                    }
                }
                frame.stack.push(Value::bool(deleted));
            }
            Op::Invalidate => {
                let v = pop(&mut frame.stack)?;
                let r = self.invalidate_value(v)?;
                frame.stack.push(Value::bool(r));
            }
            Op::TypeOfMember(name) => {
                let recv = pop(&mut frame.stack)?;
                let r = match self.lookup_member_exist(&recv, name)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::TypeOfThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let r = match self.lookup_this_member_exist(this_id, name)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::TypeOfIndex => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let r = match self.lookup_index_exist(&recv, &idx)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::SetMemberIgnore(name) => {
                let val = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                self.set_prop_ignore(&obj, name, val.clone())?;
                frame.stack.push(val);
            }
            Op::SetIndexIgnore => {
                let val = pop(&mut frame.stack)?;
                let idx = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                let key = ops::to_string(&idx);
                self.set_prop_ignore(&obj, &key, val.clone())?;
                frame.stack.push(val);
            }
            Op::StoreThisMemberIgnore(name) => {
                let val = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let this_id = frame.this_id(self.globals);
                let obj = Value::Object(this_id);
                self.set_prop_ignore(&obj, name, val)?;
            }
            Op::GetMemberIgnore(name) => {
                let recv = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let v = self.raw_get_member(&recv, name, this_id)?;
                frame.stack.push(v);
            }
            Op::GetIndexIgnore => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let v = self.raw_get_index(&recv, &idx, this_id)?;
                frame.stack.push(v);
            }
            Op::GetThisMemberIgnore(name) => {
                let this_id = frame.this_id(self.globals);
                let target = if this_id != self.globals
                    && self.resolve_member(this_id, name)?.is_none()
                {
                    self.globals
                } else {
                    this_id
                };
                let recv = Value::Object(target);
                let v = self.raw_get_member(&recv, name, this_id)?;
                frame.stack.push(v);
            }
            Op::DefaultPropGet => {
                let v = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let r = self.default_prop_get_value(&v, this_id)?;
                frame.stack.push(r);
            }
            Op::DefaultPropSet => {
                let val = pop(&mut frame.stack)?;
                let target = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                self.default_prop_set_value(&target, this_id, val.clone())?;
                frame.stack.push(val);
            }
            Op::IsValid => {
                let v = pop(&mut frame.stack)?;
                let r = self.is_valid_value(&v);
                frame.stack.push(Value::bool(r));
            }
            Op::Eval | Op::EvalVoid => {
                let v = pop(&mut frame.stack)?;
                let src = ops::to_string(&v);
                let this_id = frame.this_id(self.globals);
                let res = if src.is_empty() {
                    Value::Void
                } else if matches!(op, Op::Eval) {
                    self.eval_expression_with_this(&src, Some(this_id))?
                } else {
                    let _ = self.eval_source_with_this(&src, Some(this_id))?;
                    Value::Void
                };
                frame.stack.push(res);
            }
            Op::InContextOf => {
                let context = pop(&mut frame.stack)?;
                let callee = pop(&mut frame.stack)?;
                let r = self.bind_context(callee, context);
                frame.stack.push(r);
            }
            Op::DefineProperty(name, getter, setter) => {
                let mut get = None;
                if let Some(fi) = *getter {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property getter index")
                    })?;
                    let fo = FunctionObject {
                        code: FunctionCode::Stack(proto),
                        this_obj: None,
                        super_class: frame.super_class,
                        canonical: None,
                    };
                    let id = self.alloc_obj(ScriptObject::closure(fo));
                    get = Some(AccessorGetter::Script(id));
                }
                let mut set = None;
                if let Some(fi) = *setter {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property setter index")
                    })?;
                    let fo = FunctionObject {
                        code: FunctionCode::Stack(proto),
                        this_obj: None,
                        super_class: frame.super_class,
                        canonical: None,
                    };
                    let id = self.alloc_obj(ScriptObject::closure(fo));
                    set = Some(AccessorSetter::Script(id));
                }
                let this_id = frame.this_id(self.globals);
                let prop = self.new_property_object(get, set, Some(this_id));
                if let Some(o) = self.arena.get_mut(this_id) {
                    o.props
                        .insert(name.clone(), PropSlot::Data(Value::Object(prop)));
                }
            }

            Op::Unary(uop) => {
                let v = pop(&mut frame.stack)?;
                let r = ops::unary(*uop, &v);
                frame.stack.push(r);
            }
            Op::Binary(bop) => {
                let b = pop(&mut frame.stack)?;
                let a = pop(&mut frame.stack)?;
                let r = if *bop == BinOp::InstanceOf {
                    self.instanceof_value(&a, &b)?
                } else {
                    ops::binary(*bop, &a, &b)?
                };
                frame.stack.push(r);
            }

            Op::Jump(target) => return Ok(Flow::Jump(*target)),
            Op::JumpIfFalse(target) => {
                let v = pop(&mut frame.stack)?;
                if !ops::truthy(&v) {
                    return Ok(Flow::Jump(*target));
                }
            }
            Op::JumpIfTrue(target) => {
                let v = pop(&mut frame.stack)?;
                if ops::truthy(&v) {
                    return Ok(Flow::Jump(*target));
                }
            }

            Op::Call(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let callee = pop(&mut frame.stack)?;
                let caller_this = self.caller_this();
                let (r, writes) = self.call_value_out(callee, Some(caller_this), args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallMethod(name, argc) => {
                let args = self.take_call_args(frame, argc)?;
                let recv = pop(&mut frame.stack)?;
                let (r, writes) = self.call_method_out(recv, name, args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallThisMethod(name, argc) => {
                let args = self.take_call_args(frame, argc)?;
                let this_id = frame.this_id(self.globals);
                let (r, writes) = self.call_this_method_out(this_id, name, args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallSuperMethod(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let (r, writes) = self.call_super_method_out(sup, this_id, &name, args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallVoid(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let callee = pop(&mut frame.stack)?;
                let caller_this = self.caller_this();
                let (_, writes) =
                    self.call_value_out_ex(callee, Some(caller_this), args, false)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
            }
            Op::CallMethodVoid(name, argc) => {
                let args = self.take_call_args(frame, argc)?;
                let recv = pop(&mut frame.stack)?;
                let (_, writes) = self.call_method_out_ex(recv, name, args, false)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
            }
            Op::CallThisMethodVoid(name, argc) => {
                let args = self.take_call_args(frame, argc)?;
                let this_id = frame.this_id(self.globals);
                let (_, writes) =
                    self.call_this_method_out_ex(this_id, name, args, false)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
            }
            Op::CallSuperMethodVoid(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let (_, writes) =
                    self.call_super_method_out_ex(sup, this_id, &name, args, false)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
            }
            Op::New(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let callee = pop(&mut frame.stack)?;
                let r = self.new_value(callee, args)?;
                frame.stack.push(r);
            }
            Op::Return => {
                let v = frame.stack.pop().unwrap_or(Value::Void);
                frame.ret = Some(v);
                return Ok(Flow::Return);
            }
            Op::Throw => {
                let v = pop(&mut frame.stack)?;
                return Err(TjsThrow::from_value(v));
            }
            Op::PushTry(idx) => {
                frame.try_stack.push(*idx as usize);
            }
            Op::PopTry => {
                frame.try_stack.pop();
            }

            Op::MakeClosure(idx) => {
                let proto = self
                    .program
                    .function(*idx)
                    .ok_or_else(|| TjsThrow::error("internal error: bad function index"))?;
                // A named nested function declaration shares the closure
                // object pre-installed on the enclosing function object, so
                // properties set through either reference stay in sync
                // (reference context object identity).
                if let Some(self_id) = frame.closure_self {
                    let host = self.raw_host(self_id);
                    let outer_proto = match self.arena.get(host).map(|o| &o.data) {
                        Some(ObjectData::Closure(fo)) => match &fo.code {
                            FunctionCode::Stack(p) => Some(p.clone()),
                            FunctionCode::Legacy(_) => None,
                        },
                        _ => None,
                    };
                    if let Some(outer) = outer_proto {
                        if let Some((name, _)) =
                            outer.nested_decls.iter().find(|(_, fi)| fi == idx)
                        {
                            if let Some(PropSlot::Data(Value::Object(child))) =
                                self.arena.get(host).and_then(|o| o.props.get(name))
                            {
                                let child = *child;
                                frame.stack.push(Value::Object(child));
                                return Ok(Flow::Next);
                            }
                        }
                    }
                }
                let id = self.make_stack_closure(proto, frame.super_class);
                frame.stack.push(Value::Object(id));
            }
            Op::MakeClass(idx) => {
                let tpl = self.class_template(*idx)?;
                let base_count = tpl.base_count as usize;
                let mut bases: Vec<ObjId> = Vec::with_capacity(base_count);
                for _ in 0..base_count {
                    match pop(&mut frame.stack)? {
                        Value::Object(id) => bases.push(id),
                        _ => {
                            return Err(TjsThrow::error(format!(
                                "the expression after 'extends' must evaluate to an object (class {})",
                                tpl.name
                            )))
                        }
                    }
                }
                bases.reverse();
                let id = self.build_class_object(&tpl, bases)?;
                frame.stack.push(Value::Object(id));
            }
            Op::MakeClassDeferred(idx) => {
                let tpl = self.class_template(*idx)?;
                let id = self.build_class_object(&tpl, Vec::new())?;
                frame.stack.push(Value::Object(id));
            }
            Op::BindClassBases(count) => {
                let count = *count as usize;
                let mut bases: Vec<ObjId> = Vec::with_capacity(count);
                for _ in 0..count {
                    match pop(&mut frame.stack)? {
                        Value::Object(id) => bases.push(id),
                        _ => {
                            return Err(TjsThrow::error(
                                "the expression after 'extends' must evaluate to an object",
                            ))
                        }
                    }
                }
                bases.reverse();
                let class = pop(&mut frame.stack)?;
                let Value::Object(cid) = class else {
                    return Err(TjsThrow::error(
                        "cannot bind base classes: value is not a class object",
                    ));
                };
                self.bind_class_bases(cid, bases)?;
                frame.stack.push(Value::Object(cid));
            }
        }
        Ok(Flow::Next)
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
            // Re-entrant invalidate from inside finalize: no-op success.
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
            // Native instance destructors (ClassInstances[i]->Invalidate()).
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
            // Drop native resources (regex engine, array items, ...) eagerly
            // via Rust ownership instead of keeping C++-style manual frees.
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
                ScriptObject::class(cd)
            }
            Some(ObjectData::NativeFunction { func, .. }) => {
                ScriptObject::native_function(*func, this_obj)
            }
            _ => return Value::Object(fid),
        };
        let nid = self.alloc_obj(new_obj);
        Value::Object(nid)
    }

    pub(super) fn take_call_args(&mut self, frame: &mut Frame, argc: &Argc) -> Result<Vec<Value>, TjsThrow> {
        match argc {
            Argc::Count(n) => self.take_args(&mut frame.stack, *n),
            Argc::Omit => Ok(frame.call_args.clone()),
            Argc::Args(kinds) => {
                let stack_count = kinds
                    .iter()
                    .filter(|k| !matches!(k, CallArgKind::ExpandUnnamed))
                    .count();
                let start = frame
                    .stack
                    .len()
                    .checked_sub(stack_count)
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let values = frame.stack.split_off(start);
                let mut out = Vec::new();
                let mut vi = 0usize;
                for k in kinds {
                    match k {
                        CallArgKind::Value => {
                            out.push(values[vi].clone());
                            vi += 1;
                        }
                        CallArgKind::ExpandArray => {
                            let v = &values[vi];
                            vi += 1;
                            if let Value::Object(id) = v {
                                if let Ok(st) =
                                    self.native_state::<crate::array::ArrayState>(*id)
                                {
                                    out.extend(st.items.iter().cloned());
                                }
                            }
                        }
                        CallArgKind::ExpandUnnamed => {
                            let base = frame.unnamed_rest_base as usize;
                            if base < frame.call_args.len() {
                                out.extend(frame.call_args[base..].iter().cloned());
                            }
                        }
                    }
                }
                Ok(out)
            }
        }
    }

    pub(super) fn take_args(&mut self, stack: &mut Vec<Value>, argc: u32) -> Result<Vec<Value>, TjsThrow> {
        let n = argc as usize;
        let start = stack
            .len()
            .checked_sub(n)
            .ok_or_else(|| TjsThrow::error("stack underflow"))?;
        let mut out = self.arg_pool.pop().unwrap_or_default();
        out.clear();
        out.reserve(n);
        for i in start..stack.len() {
            out.push(std::mem::replace(&mut stack[i], Value::Void));
        }
        stack.truncate(start);
        Ok(out)
    }
}
