//! Value/member calls, constructors and instanceof helpers.

use super::*;

impl Vm {
    // ---- calls / construction --------------------------------------------

    pub fn call_value(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        Ok(self.call_value_out(callee, this, args)?.0)
    }

    pub(super) fn invoke_native_with_out(
        &mut self,
        f: NativeMethodFn,
        this: ObjId,
        args: &[Value],
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let saved = std::mem::take(&mut self.native_out_writes);
        let saved_discarded = self.native_result_discarded;
        self.native_result_discarded = !result_needed;
        let r = f(self, this, args);
        self.native_result_discarded = saved_discarded;
        let writes = std::mem::take(&mut self.native_out_writes);
        self.native_out_writes = saved;
        Ok((r?, writes))
    }

    pub(crate) fn call_value_out(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        self.call_value_out_ex(callee, this, args, true)
    }

    pub(crate) fn call_value_out_ex(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let id = match callee {
            Value::Object(id) => self.deref_self_bound(id),
            _ => return Err(TjsThrow::error("not a function")),
        };
        self.ensure_valid(id)?;
        enum Target {
            Stack(Rc<FunctionProto>, Option<ObjId>, Option<ObjId>),
            Legacy(Rc<LegacyContext>, Option<ObjId>, Option<ObjId>),
            Class(ClassData),
            Native(NativeMethodFn, Option<ObjId>),
        }
        let target = match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => match &fo.code {
                FunctionCode::Reg(proto) => {
                    Some(Target::Stack(proto.clone(), fo.this_obj, fo.super_class))
                }
                FunctionCode::Legacy(ctx) => {
                    Some(Target::Legacy(ctx.clone(), fo.this_obj, fo.canonical))
                }
            },
            Some(ObjectData::Class(cd)) => Some(Target::Class((**cd).clone())),
            Some(ObjectData::NativeFunction { func, this_obj }) => {
                Some(Target::Native(*func, *this_obj))
            }
            _ => None,
        };
        match target {
            Some(Target::Stack(proto, bound_this, super_class)) => {
                let call_this = bound_this.or(this);
                let r = self.invoke(&proto, call_this, super_class, args, Some(id))?;
                Ok((r, Vec::new()))
            }
            Some(Target::Legacy(ctx, bound_this, canonical)) => {
                let call_this = bound_this.or(this);
                let self_obj = canonical.or(Some(id));
                let r = match ctx.context_type {
                    LegacyContextType::TopLevel => {
                        let t = call_this.or(Some(self.globals));
                        self.recycle_args(args);
                        legacy::exec_legacy(self, ctx, t, Vec::new(), 0, self_obj)?
                    }
                    LegacyContextType::Function
                    | LegacyContextType::ExprFunction
                    | LegacyContextType::PropertyGetter
                    | LegacyContextType::PropertySetter
                    | LegacyContextType::Class => {
                        legacy::exec_legacy(self, ctx, call_this, args, 0, self_obj)?
                    }
                    LegacyContextType::Property => {
                        return Err(TjsThrow::error("not a function"))
                    }
                    LegacyContextType::SuperClassGetter => {
                        self.recycle_args(args);
                        Value::Void
                    }
                };
                Ok((r, Vec::new()))
            }
            Some(Target::Class(cd)) => {
                // Calling a class object as a plain function does not create a
                // new instance: it initialises class members / native state on
                // the current `this` (legacy class inheritance idiom
                // `CHGTHIS base, this; CALL base`, and tTJSNativeClass::FuncCall
                // with membername == NULL).
                let this_id = cd.this_obj.or(this).unwrap_or(self.globals);
                let class_id = cd.canonical.unwrap_or(id);
                let real_cd = match self.arena.get(class_id).map(|o| &o.data) {
                    Some(ObjectData::Class(c)) => (**c).clone(),
                    _ => cd,
                };
                self.class_init_on_this(class_id, &real_cd, this_id)?;
                self.recycle_args(args);
                Ok((Value::Void, Vec::new()))
            }
            Some(Target::Native(func, bound)) => {
                let call_this = bound.or(this).unwrap_or(self.globals);
                let r = self
                    .invoke_native_with_out(func, call_this, &args, result_needed);
                self.recycle_args(args);
                r
            }
            None => {
                if let Some(f) = self.find_class_ops(id, |o| o.call) {
                    let saved_discarded = self.native_result_discarded;
                    self.native_result_discarded = !result_needed;
                    let r = f(self, id, this, args);
                    self.native_result_discarded = saved_discarded;
                    return r.map(|v| (v, Vec::new()));
                }
                Err(TjsThrow::error("not a function"))
            }
        }
    }

    pub fn call_method(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        Ok(self.call_method_out(receiver, name, args)?.0)
    }

    /// Invoke a resolved member slot with the receiver's effective `this`
    /// (or an explicit `this_override` supplied by the this-proxy fallback).
    pub(super) fn call_member_slot_out(
        &mut self,
        receiver: ObjId,
        hit: MemberHit,
        name: &str,
        args: Vec<Value>,
        this_override: Option<ObjId>,
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let bound_this = self.self_bound_target(receiver);
        let default_this = this_override.unwrap_or_else(|| {
            bound_this.unwrap_or_else(|| self.effective_class_this(receiver))
        });
        let from_class = hit.from_class;
        let receiver_is_class = self.is_class_object(receiver);
        match hit.slot {
            PropSlot::Data(v) => {
                // Fast path: plain register-VM script closure. Property objects
                // and legacy property contexts are never FunctionCode::Reg, so
                // no property getter/binding checks are needed.
                if let Value::Object(fid) = &v {
                    let fid = *fid;
                    let info = match self.arena.get(fid) {
                        Some(o) if !o.invalidated => match &o.data {
                            ObjectData::Closure(fo) => match &fo.code {
                                FunctionCode::Reg(proto) => Some((
                                    proto.clone(),
                                    fo.this_obj,
                                    fo.super_class,
                                )),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((proto, bound_this, super_class)) = info {
                        let call_this = bound_this.or(Some(default_this));
                        let r = self.invoke(&proto, call_this, super_class, args, Some(fid))?;
                        return Ok((r, Vec::new()));
                    }
                }
                // A stored legacy property context acts like a callable
                // property: invoke its getter and call the resulting value
                // (TJSTryFuncCallViaPropGet).
                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                    let prop_this = pthis.unwrap_or(default_this);
                    let f = legacy::call_legacy_property_get(self, &pctx, prop_this)?;
                    return self.call_value_out_ex(f, Some(prop_this), args, result_needed);
                }
                if let Value::Object(pid) = &v {
                    if self.is_property_object(*pid) {
                        let (f, prop_this) = if from_class && !receiver_is_class {
                            (self.property_object_get_as(*pid, default_this)?, default_this)
                        } else {
                            let sel = self.property_object_this(*pid).unwrap_or(default_this);
                            (self.property_object_get(*pid, sel)?, sel)
                        };
                        return self.call_value_out_ex(f, Some(prop_this), args, result_needed);
                    }
                }
                // A class object's member closures are unbound, so calling
                // e.g. `global.Base.Base(...)` uses the caller's `this`
                // (multiple-inheritance base constructor pattern).
                self.call_value_out_ex(v, Some(default_this), args, result_needed)
            }
            PropSlot::Accessor { get, .. } => match get {
                Some(_) => {
                    let v = self.call_getter(default_this, get)?;
                    self.call_value_out_ex(v, Some(default_this), args, result_needed)
                }
                None => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeMethod(def) => match def.kind {
                NativeMemberKind::Method(f) => {
                    let r =
                        self.invoke_native_with_out(f, default_this, &args, result_needed);
                    self.recycle_args(args);
                    r
                }
                NativeMemberKind::Property { .. } => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeCtor(def) => {
                let f = def.construct.ok_or_else(|| {
                    TjsThrow::error(format!(
                        "native class '{}' has no constructor",
                        def.name
                    ))
                })?;
                let r = self.invoke_native_with_out(f, default_this, &args, result_needed);
                self.recycle_args(args);
                r
            }
        }
    }

    /// Direct call on the TJS2 this-proxy (`VM_CALLD` with the `-2` proxy
    /// register): look up the member on `this` first, and if the lookup
    /// misses — a Dictionary context object's `FuncCall` reports
    /// MEMBERNOTFOUND even though its `PropGet` returns void — retry on the
    /// global object, invoking the function with `this` still bound as the
    /// receiver (`tTJSObjectProxy::FuncCall`).
    pub(crate) fn call_this_method_out(
        &mut self,
        this_id: ObjId,
        name: &str,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        self.call_this_method_out_ex(this_id, name, args, true)
    }

    pub(super) fn reg_closure_call_info(
        &self,
        fid: ObjId,
    ) -> Option<(Rc<FunctionProto>, Option<ObjId>, Option<ObjId>)> {
        match self.arena.get(fid) {
            Some(o) if !o.invalidated => match &o.data {
                ObjectData::Closure(fo) => match &fo.code {
                    FunctionCode::Reg(proto) => {
                        Some((proto.clone(), fo.this_obj, fo.super_class))
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// Resolve an own register-VM script closure member for the this-proxy
    /// fast call path.
    pub(super) fn this_reg_closure_target(
        &self,
        this_id: ObjId,
        name: &str,
    ) -> Option<(ObjId, Rc<FunctionProto>, Option<ObjId>, Option<ObjId>)> {
        let o = self.arena.get(this_id)?;
        if o.invalidated
            || matches!(o.data, ObjectData::Class(_))
            || matches!(
                &o.data,
                ObjectData::Closure(fo)
                    if matches!(
                        &fo.code,
                        FunctionCode::Legacy(c)
                            if c.context_type == LegacyContextType::Class
                    )
            )
        {
            return None;
        }
        let PropSlot::Data(Value::Object(fid)) = o.props.get(name)? else {
            return None;
        };
        let fid = *fid;
        let (proto, bound, sup) = self.reg_closure_call_info(fid)?;
        Some((fid, proto, bound, sup))
    }

    /// Resolve a member register-VM script closure on an ordinary receiver for
    /// the method-call fast path.
    pub(super) fn member_reg_closure_target(
        &mut self,
        receiver: ObjId,
        name: &str,
    ) -> Option<(ObjId, Rc<FunctionProto>, Option<ObjId>, Option<ObjId>)> {
        let fid = match self.member_closure_probe(receiver, name) {
            Some(fid) => fid,
            None => {
                if self.is_class_object(receiver) {
                    return None;
                }
                let hit = self.resolve_member(receiver, name).ok()??;
                match hit.slot {
                    PropSlot::Data(Value::Object(fid)) => fid,
                    _ => return None,
                }
            }
        };
        let (proto, bound, sup) = self.reg_closure_call_info(fid)?;
        Some((fid, proto, bound, sup))
    }

    /// Direct own-property / meta-class probe for a data member holding an
    /// object (the common script method / closure shape). Returns `None` when
    /// the fast tables cannot answer — class-object receivers, classes with
    /// pending lazy base binding, or a name held only by a non-data slot or an
    /// inherited base — so the caller falls back to full member resolution.
    pub(crate) fn member_closure_probe(&self, receiver: ObjId, name: &str) -> Option<ObjId> {
        let o = self.arena.get(receiver)?;
        let is_class = matches!(o.data, ObjectData::Class(_))
            || matches!(
                &o.data,
                ObjectData::Closure(fo)
                    if matches!(
                        &fo.code,
                        FunctionCode::Legacy(c)
                            if c.context_type == LegacyContextType::Class
                    )
            );
        if is_class {
            return None;
        }
        let meta_obj = o.meta.and_then(|m| self.arena.get(m));
        if let Some(mo) = meta_obj {
            if let ObjectData::Class(cd) = &mo.data {
                // Lazy base binding must run before member lookup is trusted.
                if cd.base_init.is_some() && !cd.bases_resolved && !cd.bases_resolving {
                    return None;
                }
            }
        }
        if let Some(PropSlot::Data(Value::Object(fid))) = o.props.get(name) {
            return Some(*fid);
        }
        if let Some(PropSlot::Data(Value::Object(fid))) =
            meta_obj.and_then(|mo| mo.props.get(name))
        {
            return Some(*fid);
        }
        None
    }

    pub(crate) fn call_this_method_out_ex(
        &mut self,
        this_id: ObjId,
        name: &str,
        args: Vec<Value>,
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let globals = self.globals;
        // Fast path: own data member on an ordinary object holding a plain
        // register-VM script closure (e.g. global function calls).
        let fast = {
            match self.arena.get(this_id) {
                Some(o)
                    if !o.invalidated
                        && !matches!(o.data, ObjectData::Class(_))
                        && !matches!(
                            &o.data,
                            ObjectData::Closure(fo)
                                if matches!(
                                    &fo.code,
                                    FunctionCode::Legacy(c)
                                        if c.context_type == LegacyContextType::Class
                                )
                        ) =>
                {
                    if let Some(PropSlot::Data(Value::Object(fid))) = o.props.get(name) {
                        let fid = *fid;
                        self.reg_closure_call_info(fid)
                            .map(|(p, b, s)| (fid, p, b, s))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some((fid, proto, bound_this, super_class)) = fast {
            let call_this = bound_this.or(Some(this_id));
            let r = self.invoke(&proto, call_this, super_class, args, Some(fid))?;
            return Ok((r, Vec::new()));
        }
        self.ensure_valid(this_id)?;
        if let Some(hit) = self.resolve_member(this_id, name)? {
            return self.call_member_slot_out(this_id, hit, name, args, None, result_needed);
        }
        if self.call_missing.contains(&this_id) && !self.missing_busy.contains(&this_id) {
            let missing_val = self.get_prop_value(&Value::Object(this_id), name)?;
            if !missing_val.is_void() {
                return self.call_value_out_ex(missing_val, Some(this_id), args, result_needed);
            }
        }
        if this_id != globals {
            if let Some(hit) = self.resolve_member(globals, name)? {
                return self.call_member_slot_out(
                    globals,
                    hit,
                    name,
                    args,
                    Some(this_id),
                    result_needed,
                );
            }
            if self.call_missing.contains(&globals) && !self.missing_busy.contains(&globals) {
                let missing_val = self.get_prop_value(&Value::Object(globals), name)?;
                if !missing_val.is_void() {
                    return self.call_value_out_ex(
                        missing_val,
                        Some(this_id),
                        args,
                        result_needed,
                    );
                }
            }
        }
        if let Some(cur) = self.legacy_ctx_stack.last().cloned() {
            let mut p = cur.parent;
            let mut depth = 0usize;
            while let Some(pid) = p {
                depth += 1;
                if depth > 32 {
                    break;
                }
                let Some(pctx) = crate::legacy::legacy_ctx_rc(self, pid) else {
                    break;
                };
                let key = std::rc::Rc::as_ptr(&pctx) as usize;
                if let Some(&t) = self.legacy_ctx_this.get(&key) {
                    if let Some(hit) = self.resolve_member(t, name)? {
                        return self.call_member_slot_out(
                            t,
                            hit,
                            name,
                            args,
                            Some(t),
                            result_needed,
                        );
                    }
                }
                p = pctx.parent;
            }
        }
        Err(TjsThrow::error(format!(
            "Member \"{}\" does not exist",
            name
        )))
    }

    pub(crate) fn call_method_out(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        self.call_method_out_ex(receiver, name, args, true)
    }

    pub(crate) fn call_method_out_ex(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        match &receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    return self.call_member_slot_out(id, hit, name, args, None, result_needed);
                }
                if self.call_missing.contains(&id) && !self.missing_busy.contains(&id) {
                    let missing_val = self.get_prop_value(&Value::Object(id), name)?;
                    if !missing_val.is_void() {
                        return self.call_value_out_ex(missing_val, Some(id), args, result_needed);
                    }
                }
                Err(TjsThrow::error(format!(
                    "property '{}' not found or not callable",
                    name
                )))
            }
            Value::String(s) => {
                let r = self.string_method(s.clone(), name, &args)?;
                self.recycle_args(args);
                Ok((r, Vec::new()))
            }
            Value::Integer(_) | Value::Real(_) => {
                let r = self.number_method(name, &receiver, args)?;
                Ok((r, Vec::new()))
            }
            Value::Octet(b) => {
                let r = self.octet_method(b.clone(), name, args)?;
                Ok((r, Vec::new()))
            }
            _ => Err(TjsThrow::error(format!(
                "cannot call method '{}' on this value",
                name
            ))),
        }
    }

    pub(super) fn octet_method(
        &mut self,
        bytes: Rc<[u8]>,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        if name == "unpack" {
            if args.is_empty() {
                return Err(TjsThrow::error("unpack requires a template string"));
            }
            let Value::String(template) = &args[0] else {
                return Err(TjsThrow::error("unpack template must be a string"));
            };
            let items = crate::octpack::octet_unpack(template, &bytes)?;
            let id = crate::array::new_array_object(self, items);
            return Ok(Value::Object(id));
        }
        Err(TjsThrow::error(format!("member '{}' not found", name)))
    }

    pub(super) fn call_super_method_out(
        &mut self,
        sup: ObjId,
        this: ObjId,
        name: &str,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        self.call_super_method_out_ex(sup, this, name, args, true)
    }

    pub(super) fn call_super_method_out_ex(
        &mut self,
        sup: ObjId,
        this: ObjId,
        name: &str,
        args: Vec<Value>,
        result_needed: bool,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let hit_opt = self.resolve_member(sup, name)?;
        let hit = hit_opt
            .ok_or_else(|| TjsThrow::error(format!("super member '{}' not found", name)))?;
        match hit.slot {
            PropSlot::Data(v) => self.call_value_out_ex(v, Some(this), args, result_needed),
            PropSlot::Accessor { get, .. } => match get {
                Some(_) => {
                    let v = self.call_getter(this, get)?;
                    self.call_value_out_ex(v, Some(this), args, result_needed)
                }
                None => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeMethod(def) => match def.kind {
                NativeMemberKind::Method(f) => {
                    self.invoke_native_with_out(f, this, &args, result_needed)
                }
                NativeMemberKind::Property { .. } => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeCtor(def) => {
                let f = def
                    .construct
                    .ok_or_else(|| TjsThrow::error("native class has no constructor"))?;
                self.invoke_native_with_out(f, this, &args, result_needed)
            }
        }
    }

    // ---- instanceof -------------------------------------------------------

    pub(super) fn instanceof_value(&self, value: &Value, rhs: &Value) -> Result<Value, TjsThrow> {
        let name = match rhs {
            Value::String(s) => s.to_string(),
            Value::Object(id) => match self.arena.get(*id).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.name.clone(),
                _ => ops::to_string(rhs),
            },
            _ => ops::to_string(rhs),
        };
        Ok(Value::Integer(
            if self.is_instance_named(value, &name) { 1 } else { 0 },
        ))
    }

    pub(super) fn is_instance_named(&self, value: &Value, name: &str) -> bool {
        if matches!(value, Value::Void) {
            return false;
        }
        if name == "Object" {
            return true;
        }
        match value {
            Value::Integer(_) | Value::Real(_) => name == "Number",
            Value::String(_) => name == "String",
            Value::Object(id) => {
                let Some(o) = self.arena.get(*id) else {
                    return false;
                };
                if o.class_names.iter().any(|n| n == name) {
                    return true;
                }
                match &o.data {
                    ObjectData::Closure(fo) => match &fo.code {
                        FunctionCode::Reg(_) => name == "Function",
                        FunctionCode::Legacy(ctx) => match ctx.context_type {
                            LegacyContextType::Function | LegacyContextType::ExprFunction => {
                                name == "Function"
                            }
                            LegacyContextType::Property => name == "Property",
                            LegacyContextType::Class => name == "Class",
                            _ => false,
                        },
                    },
                    ObjectData::NativeFunction { .. } => name == "Function",
                    ObjectData::Class(_) => {
                        name == "Class" || self.class_chain_has_name(*id, name)
                    }
                    ObjectData::Native(store) => {
                        if store.components.iter().any(|c| c.class.name == name) {
                            return true;
                        }
                        match o.meta {
                            Some(meta) => self.class_chain_has_name(meta, name),
                            None => false,
                        }
                    }
                    ObjectData::SelfBound(_) | ObjectData::None => match o.meta {
                        Some(meta) => self.class_chain_has_name(meta, name),
                        None => false,
                    },
                }
            }
            _ => false,
        }
    }

    pub(crate) fn instanceof_named(&self, value: &Value, name: &str) -> bool {
        self.is_instance_named(value, name)
    }

    pub(crate) fn is_dictionary_object(&self, id: ObjId) -> bool {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .components
                .iter()
                .any(|c| c.class.name == "Dictionary"),
            _ => false,
        }
    }

    pub(crate) fn is_legacy_proxy(&self, id: ObjId) -> bool {
        self.legacy_proxy == Some(id)
    }

    pub(crate) fn legacy_in_class_init(&self, id: ObjId) -> bool {
        self.legacy_class_init_insts.contains(&id)
    }

    /// Resolve only an object's own property (no meta/base/super chain).
    pub(crate) fn resolve_own_member(&mut self, start: ObjId, name: &str) -> Option<MemberHit> {
        let o = self.arena.get(start)?;
        let slot = o.props.get(name)?.clone();
        let from_class = matches!(o.data, ObjectData::Class(_))
            || self.is_legacy_class_ctx_data(&o.data);
        Some(MemberHit { slot, from_class })
    }

    pub(crate) fn legacy_proxy(&mut self) -> ObjId {
        if let Some(id) = self.legacy_proxy {
            return id;
        }
        let id = self.alloc_obj(ScriptObject::plain());
        self.legacy_proxy = Some(id);
        id
    }
}
