//! Member resolution, property lookup and assignment.

use super::*;

impl Vm {
    pub(crate) fn resolve_member(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        self.ensure_class_bases_for_lookup(start)?;
        self.resolve_member_inner(start, name)
    }

    /// Like `resolve_member`, but the caller has already verified that `start`
    /// has no own slot for `name`, so the own-property probe is skipped (one
    /// fewer name hash on the meta-class / inheritance lookup path).
    pub(crate) fn resolve_member_no_own(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        self.ensure_class_bases_for_lookup(start)?;
        self.resolve_member_inner_ex(start, name, true)
    }

    pub(super) fn resolve_member_inner(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        self.resolve_member_inner_ex(start, name, false)
    }

    fn resolve_member_inner_ex(&mut self, start: ObjId, name: &str, skip_own: bool) -> Result<Option<MemberHit>, TjsThrow> {
        let start_is_class = self.is_class_object(start);
        // Fast path: own property on the starting object (the common case for
        // globals, instances and dictionaries). Avoids every heap allocation.
        if !skip_own {
            if let Some(o) = self.arena.get(start) {
                if let Some(slot) = o.props.get(name) {
                    let skip_static = !start_is_class
                        && match slot {
                            PropSlot::NativeMethod(def) => def.flags.is_static,
                            PropSlot::Accessor { is_static, .. } => *is_static,
                            _ => false,
                        };
                    if !skip_static {
                        let from_class = matches!(o.data, ObjectData::Class(_))
                            || self.is_legacy_class_ctx_data(&o.data);
                        return Ok(Some(MemberHit {
                            slot: slot.clone(),
                            from_class,
                        }));
                    }
                }
            }
        }
        // Fast path: instance member on its direct meta class (the common
        // method/field lookup for script class instances). Avoids the general
        // inheritance worklist when the meta class owns the member.
        if !start_is_class {
            let meta = self.arena.get(start).and_then(|o| o.meta);
            if let Some(meta) = meta {
                if let Some(mo) = self.arena.get(meta) {
                    if let Some(slot) = mo.props.get(name) {
                        let skip_static = match slot {
                            PropSlot::NativeMethod(def) => def.flags.is_static,
                            PropSlot::Accessor { is_static, .. } => *is_static,
                            _ => false,
                        };
                        if !skip_static {
                            let from_class = matches!(mo.data, ObjectData::Class(_))
                                || self.is_legacy_class_ctx_data(&mo.data);
                            return Ok(Some(MemberHit {
                                slot: slot.clone(),
                                from_class,
                            }));
                        }
                    }
                }
            }
        }
        // General search with inline stacks: inheritance chains are short and
        // two heap allocations per lookup otherwise dominate script loops.
        const CAP: usize = 48;
        let mut stack = [start; CAP];
        let mut sp = 1usize;
        let mut visited = [start; CAP];
        let mut vlen = 0usize;
        loop {
            if sp == 0 {
                return Ok(None);
            }
            sp -= 1;
            let cur = stack[sp];
            let mut seen = false;
            for i in 0..vlen {
                if visited[i] == cur {
                    seen = true;
                    break;
                }
            }
            if seen {
                continue;
            }
            if vlen >= 256 {
                return Err(TjsThrow::error(
                    "member lookup chain too deep (cyclic class?)",
                ));
            }
            if vlen >= CAP {
                return self.resolve_member_slow(start, name);
            }
            visited[vlen] = cur;
            vlen += 1;

            let mut need_slow = false;
            let mut legacy_pending: Option<(Rc<LegacyContext>, Option<ObjId>, Option<ObjId>)> =
                None;
            {
                let Some(o) = self.arena.get(cur) else {
                    continue;
                };
                if !(skip_own && cur == start) {
                    if let Some(slot) = o.props.get(name) {
                        let skip_static = !start_is_class
                            && match slot {
                                PropSlot::NativeMethod(def) => def.flags.is_static,
                                PropSlot::Accessor { is_static, .. } => *is_static,
                                _ => false,
                            };
                        if !skip_static {
                            let from_class = matches!(o.data, ObjectData::Class(_))
                                || self.is_legacy_class_ctx_data(&o.data);
                            return Ok(Some(MemberHit {
                                slot: slot.clone(),
                                from_class,
                            }));
                        }
                    }
                }
                let meta = o.meta;
                match &o.data {
                    ObjectData::Class(cd) => {
                        // Push order (LIFO): meta, bases in source order,
                        // canonical -> pops canonical, last base..first, meta.
                        if let Some(m) = meta {
                            if sp >= CAP {
                                need_slow = true;
                            } else {
                                stack[sp] = m;
                                sp += 1;
                            }
                        }
                        if !need_slow {
                            for b in &cd.bases {
                                if sp >= CAP {
                                    need_slow = true;
                                    break;
                                }
                                stack[sp] = *b;
                                sp += 1;
                            }
                        }
                        if !need_slow {
                            if let Some(cid) = cd.canonical {
                                if cid != cur {
                                    if sp >= CAP {
                                        need_slow = true;
                                    } else {
                                        stack[sp] = cid;
                                        sp += 1;
                                    }
                                }
                            }
                        }
                    }
                    ObjectData::Closure(fo) => match &fo.code {
                        FunctionCode::Legacy(ctx) => {
                            legacy_pending = Some((ctx.clone(), fo.canonical, meta));
                        }
                        FunctionCode::Reg(_) => {
                            if let Some(m) = meta {
                                if sp >= CAP {
                                    need_slow = true;
                                } else {
                                    stack[sp] = m;
                                    sp += 1;
                                }
                            }
                            if !need_slow {
                                if let Some(cid) = fo.canonical {
                                    if cid != cur {
                                        if sp >= CAP {
                                            need_slow = true;
                                        } else {
                                            stack[sp] = cid;
                                            sp += 1;
                                        }
                                    }
                                }
                            }
                        }
                    },
                    _ => {
                        if let Some(m) = meta {
                            if sp >= CAP {
                                need_slow = true;
                            } else {
                                stack[sp] = m;
                                sp += 1;
                            }
                        }
                    }
                }
            }
            if need_slow {
                return self.resolve_member_slow(start, name);
            }
            if let Some((ctx, canonical, meta)) = legacy_pending {
                if let Some(cid) = canonical {
                    if cid != cur {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = cid;
                        sp += 1;
                    }
                    if let Some(m) = meta {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = m;
                        sp += 1;
                    }
                } else {
                    if let Some(m) = meta {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = m;
                        sp += 1;
                    }
                    // Reference instance member lookup never walks a legacy
                    // class context's SuperClassGetter: inheritance becomes
                    // visible on the instance only after each base context's
                    // REGMEMBER copies its members onto `objthis`.
                    if ctx.context_type == LegacyContextType::Class
                        && ctx.super_getter.is_some()
                    {
                        let supers = legacy::legacy_super_classes(self, &ctx)?;
                        for sid in supers.into_iter().rev() {
                            if sp >= CAP {
                                return self.resolve_member_slow(start, name);
                            }
                            stack[sp] = sid;
                            sp += 1;
                        }
                    }
                }
            }
        }
    }

    pub(super) fn resolve_member_slow(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        let start_is_class = self.is_class_object(start);
        let mut stack: Vec<ObjId> = vec![start];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cur) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            if visited.len() >= 256 {
                return Err(TjsThrow::error(
                    "member lookup chain too deep (cyclic class?)",
                ));
            }
            visited.push(cur);
            enum Step {
                Found(PropSlot, bool),
                Push(Vec<ObjId>),
                Legacy {
                    ctx: Rc<LegacyContext>,
                    canonical: Option<ObjId>,
                    meta: Option<ObjId>,
                },
                None,
            }
            let step = {
                let Some(o) = self.arena.get(cur) else {
                    continue;
                };
                let mut found: Option<(PropSlot, bool)> = None;
                if let Some(slot) = o.props.get(name) {
                    let skip_static = !start_is_class
                        && match slot {
                            PropSlot::NativeMethod(def) => def.flags.is_static,
                            PropSlot::Accessor { is_static, .. } => *is_static,
                            _ => false,
                        };
                    if !skip_static {
                        let from_class = matches!(o.data, ObjectData::Class(_))
                            || self.is_legacy_class_ctx_data(&o.data);
                        found = Some((slot.clone(), from_class));
                    }
                }
                if let Some((slot, from_class)) = found {
                    Step::Found(slot, from_class)
                } else {
                    let meta = o.meta;
                    let mut next: Vec<ObjId> = Vec::new();
                    match &o.data {
                        ObjectData::Class(cd) => {
                            // LIFO: push bases in source order so the last base
                            // is searched first (TJS2 superclass proxy order);
                            // meta (if any) has the lowest priority. A CHGTHIS
                            // wrapper forwards to its canonical class object.
                            if let Some(meta) = meta {
                                next.push(meta);
                            }
                            for b in &cd.bases {
                                next.push(*b);
                            }
                            if let Some(cid) = cd.canonical {
                                if cid != cur {
                                    next.push(cid);
                                }
                            }
                            Step::Push(next)
                        }
                        ObjectData::Closure(fo) => match &fo.code {
                            FunctionCode::Legacy(ctx) => Step::Legacy {
                                ctx: ctx.clone(),
                                canonical: fo.canonical,
                                meta,
                            },
                            FunctionCode::Reg(_) => {
                                if let Some(meta) = meta {
                                    next.push(meta);
                                }
                                if let Some(cid) = fo.canonical {
                                    if cid != cur {
                                        next.push(cid);
                                    }
                                }
                                if next.is_empty() {
                                    Step::None
                                } else {
                                    Step::Push(next)
                                }
                            }
                        },
                        _ => {
                            if let Some(meta) = meta {
                                next.push(meta);
                            }
                            if next.is_empty() {
                                Step::None
                            } else {
                                Step::Push(next)
                            }
                        }
                    }
                }
            };
            match step {
                Step::Found(slot, from_class) => {
                    return Ok(Some(MemberHit { slot, from_class }))
                }
                Step::Push(next) => {
                    // First pushed is popped last; bases[last] is pushed last
                    // and therefore searched first.
                    for id in next {
                        stack.push(id);
                    }
                }
                Step::Legacy {
                    ctx,
                    canonical,
                    meta,
                } => {
                    if let Some(cid) = canonical {
                        if cid != cur {
                            stack.push(cid);
                        }
                        // The canonical context object handles its own super
                        // class proxy lookup when it is visited.
                        if let Some(meta) = meta {
                            stack.push(meta);
                        }
                        continue;
                    }
                    // Push order is reverse of the desired search order:
                    // meta has lowest priority, then super classes (last
                    // declared base first), and there is no canonical here.
                    if let Some(meta) = meta {
                        stack.push(meta);
                    }
                    // Reference instance member lookup never walks a legacy
                    // class context's SuperClassGetter: inheritance becomes
                    // visible on the instance only after each base context's
                    // REGMEMBER copies its members onto `objthis`.
                    if ctx.context_type == LegacyContextType::Class
                        && ctx.super_getter.is_some()
                    {
                        let supers = legacy::legacy_super_classes(self, &ctx)?;
                        for sid in supers.into_iter().rev() {
                            stack.push(sid);
                        }
                    }
                }
                Step::None => {}
            }
        }
        Ok(None)
    }

    pub(super) fn bound_get(&self, receiver: ObjId, key: BoundKey) -> Option<Value> {
        let o = self.arena.get(receiver)?;
        o.bound
            .as_ref()?
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    }

    pub(super) fn bound_put(&mut self, receiver: ObjId, key: BoundKey, val: Value) {
        if let Some(o) = self.arena.get_mut(receiver) {
            let list = o.bound.get_or_insert_with(|| Box::new(Vec::new()));
            if !list.iter().any(|(k, _)| *k == key) {
                list.push((key, val));
            }
        }
    }

    /// Reading a class-defined method through an instance binds `this` to that
    /// receiver (reference `RegisterObjectMember` copies non-static class
    /// members into each instance and unconditionally calls
    /// `ChangeClosureObjThis(Dest)`, overriding any prior `incontextof`
    /// binding; we bind lazily on read instead). The bound wrapper is cached on
    /// the receiver to avoid allocating one per method lookup.
    pub(super) fn bind_member_value(&mut self, receiver: ObjId, v: Value) -> Value {
        if let Value::Object(fid) = v {
            // Reference RegisterObjectMember unconditionally calls
            // ChangeClosureObjThis(Dest) on every object-valued class member,
            // including property objects (e.g. `&Class.prop = &GlobalProp`).
            if self.is_property_object(fid) {
                return self.bind_property_this(fid, Some(receiver));
            }
            let closure = self.arena.get(fid).and_then(|o| match &o.data {
                ObjectData::Closure(fo) => Some(fo.clone()),
                _ => None,
            });
            if let Some(mut fo) = closure {
                let key = BoundKey::Closure(fid);
                if let Some(cached) = self.bound_get(receiver, key) {
                    return cached;
                }
                fo.this_obj = Some(receiver);
                if fo.canonical.is_none() {
                    fo.canonical = Some(fid);
                }
                let nid = self.alloc_obj(ScriptObject::closure(fo));
                let bound = Value::Object(nid);
                self.bound_put(receiver, key, bound.clone());
                return bound;
            }
            return Value::Object(fid);
        }
        v
    }

    pub(crate) fn call_getter(&mut self, this: ObjId, get: Option<AccessorGetter>) -> Result<Value, TjsThrow> {
        match get {
            Some(AccessorGetter::Native(f)) => {
                // Native accessors receive the underlying native instance; a
                // self-bound script value only exists to carry ObjThis for
                // script-side member hooks.
                let this = self.deref_self_bound(this);
                f(self, this)
            }
            Some(AccessorGetter::Script(id)) => {
                self.call_value(Value::Object(id), Some(this), Vec::new())
            }
            None => Ok(Value::Void),
        }
    }

    pub(crate) fn call_setter(
        &mut self,
        this: ObjId,
        set: Option<AccessorSetter>,
        val: Value,
        name: &str,
    ) -> Result<(), TjsThrow> {
        match set {
            Some(AccessorSetter::Native(f)) => {
                let this = self.deref_self_bound(this);
                // `set_prop` stores `this` as a self-bound value so script
                // property hooks keep their ObjThis; native property setters
                // store native object ids and must see the underlying object
                // (e.g. `layer.parent = this`), not the temporary wrapper that
                // the GC will collect.
                let val = match val {
                    Value::Object(id) => match self.self_bound_target(id) {
                        Some(t) => Value::Object(t),
                        None => Value::Object(id),
                    },
                    other => other,
                };
                f(self, this, val)
            }
            Some(AccessorSetter::Script(id)) => {
                self.call_value(Value::Object(id), Some(this), vec![val])?;
                Ok(())
            }
            None => Err(TjsThrow::error(format!("property '{}' is read-only", name))),
        }
    }

    pub(crate) fn member_get(&mut self, receiver: ObjId, hit: MemberHit) -> Result<Value, TjsThrow> {
        match hit.slot {
            PropSlot::Data(v) => {
                if !matches!(v, Value::Object(_)) {
                    // Scalar data values are never property objects and never
                    // need this-binding; skip receiver class inspection.
                    return Ok(v);
                }
                let receiver_is_class = self.is_class_object(receiver);
                let effective = if receiver_is_class {
                    self.effective_class_this(receiver)
                } else {
                    receiver
                };
                // A self-bound reference (e.g. `Layer.font`) provides its own
                // `this`; otherwise TJSDefaultPropGet receives the caller's
                // `this` (`ra[-1]`) as objthis: when a stored property object
                // has no bound ObjThis its getter runs with the current frame's
                // `this` (e.g. `global._origFontHeightProp` read inside a
                // property getter whose `this` is the Font instance).
                // Reference PropGet objthis: `clo.ObjThis ? clo.ObjThis : ra[-1]`.
                // A receiver value carrying its own objthis (self-bound reference
                // like `Layer.font`, or a closure/class bound via `incontextof`)
                // supplies that as objthis; plain values fall back to the
                // caller's `this`.
                let self_this = self.self_bound_target(receiver).or_else(|| {
                    legacy::closure_bound_this(self, &Value::Object(receiver))
                });
                let caller_this = self.current_this.last().copied().unwrap_or(self.globals);
                let default_this = if receiver_is_class {
                    effective
                } else if let Some(t) = self_this {
                    t
                } else {
                    caller_this
                };
                // A stored legacy property context acts like the reference
                // TJSDefaultPropGet: invoke its getter with the property
                // closure's bound ObjThis, or the caller's selected objthis.
                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                    // Legacy (TJS2100 bytecode) property closures default their
                    // ObjThis to the receiver object, unlike Reg property objects.
                    let legacy_default = if receiver_is_class { effective } else { receiver };
                    let sel = pthis.unwrap_or(legacy_default);
                    return legacy::call_legacy_property_get(self, &pctx, sel);
                }
                if let Value::Object(pid) = &v {
                    if self.is_property_object(*pid) {
                        // Reference RegisterObjectMember copies class members
                        // into each new instance and unconditionally rebinds
                        // any object value's ObjThis to the instance — including
                        // property objects. Keep that lazy here: a property
                        // object taken from a class (e.g. a top-level property
                        // assigned to a class member via `&Class.member = &Prop`)
                        // runs its getter with the instance as `this`.
                        if hit.from_class && !receiver_is_class {
                            let bind_this = self_this.unwrap_or(receiver);
                            return self.property_object_get_as(*pid, bind_this);
                        }
                        let sel = self.property_object_this(*pid).unwrap_or(default_this);
                        return self.property_object_get(*pid, sel);
                    }
                }
                // TJS2 copies class members into each instance with ObjThis
                // set to the instance; class objects themselves keep their
                // member closures unbound (ObjThis == NULL). We bind lazily on
                // read instead of copying.
                if hit.from_class && !receiver_is_class {
                    let bind_this = self_this.unwrap_or(receiver);
                    Ok(self.bind_member_value(bind_this, v))
                } else {
                    Ok(v)
                }
            }
            PropSlot::Accessor { get, .. } => {
                let this = if self.is_class_object(receiver) {
                    self.effective_class_this(receiver)
                } else if let Some(t) = self.self_bound_target(receiver) {
                    t
                } else {
                    receiver
                };
                self.call_getter(this, get)
            }
            PropSlot::NativeMethod(def) => match def.kind {
                NativeMemberKind::Method(f) => {
                    // Native class objects store unbound method closures
                    // (ObjThis == NULL); instances get a bound copy. Reading a
                    // method from the class object keeps it unbound so a later
                    // call inherits the caller's `this`.
                    let receiver_is_class = self.is_class_object(receiver);
                    let self_this = self.self_bound_target(receiver);
                    let bound_this = if receiver_is_class {
                        None
                    } else {
                        Some(self_this.unwrap_or(receiver))
                    };
                    let key = BoundKey::NativeMethod(def as *const NativeMemberDef as usize);
                    if let Some(cached) = self.bound_get(receiver, key) {
                        return Ok(cached);
                    }
                    let id = self.alloc_obj(ScriptObject::native_function(f, bound_this));
                    let bound = Value::Object(id);
                    self.bound_put(receiver, key, bound.clone());
                    Ok(bound)
                }
                NativeMemberKind::Property { .. } => Err(TjsThrow::error("invalid native member")),
            },
            PropSlot::NativeCtor(def) => {
                let f = def
                    .construct
                    .ok_or_else(|| TjsThrow::error("native class has no constructor"))?;
                let key = BoundKey::NativeCtor(def as *const NativeClassDef as usize);
                if let Some(cached) = self.bound_get(receiver, key) {
                    return Ok(cached);
                }
                let receiver_is_class = self.is_class_object(receiver);
                let bound_this = if receiver_is_class { None } else { Some(receiver) };
                let id = self.alloc_obj(ScriptObject::native_function(f, bound_this));
                let bound = Value::Object(id);
                self.bound_put(receiver, key, bound.clone());
                Ok(bound)
            }
        }
    }

    pub(super) fn caller_this(&self) -> ObjId {
        self.current_this.last().copied().unwrap_or(self.globals)
    }

    pub(crate) fn is_class_object(&self, id: ObjId) -> bool {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Class(_)) => true,
            Some(ObjectData::Closure(fo)) => matches!(
                &fo.code,
                FunctionCode::Legacy(c) if c.context_type == LegacyContextType::Class
            ),
            _ => false,
        }
    }

    /// A class object value carries `ObjThis == NULL` in TJS2 (unlike normal
    /// object values), so accessing or invoking members through it forwards
    /// the caller's `this` (`ra[-1]` in the reference VM). This is what makes
    /// KAG's `global.Base.Base(env)` and `sbclass.method(...)` patterns work.
    pub(crate) fn effective_class_this(&self, receiver: ObjId) -> ObjId {
        if self.is_class_object(receiver) {
            if let Some(o) = self.arena.get(receiver) {
                match &o.data {
                    ObjectData::Closure(fo) if matches!(fo.code, FunctionCode::Legacy(_)) => {
                        if let Some(t) = fo.this_obj {
                            return t;
                        }
                    }
                    ObjectData::Class(cd) => {
                        if let Some(t) = cd.this_obj {
                            return t;
                        }
                    }
                    _ => {}
                }
            }
            self.caller_this()
        } else {
            receiver
        }
    }

    pub(crate) fn find_class_ops<T: Copy>(&self, start: ObjId, pick: fn(&ClassOps) -> Option<T>) -> Option<T> {
        const CAP: usize = 32;
        let mut stack = [start; CAP];
        let mut sp = 1usize;
        let mut visited = [start; CAP];
        let mut vlen = 0usize;
        while sp > 0 {
            sp -= 1;
            let cur = stack[sp];
            let mut seen = false;
            for i in 0..vlen {
                if visited[i] == cur {
                    seen = true;
                    break;
                }
            }
            if seen {
                continue;
            }
            if vlen >= 256 {
                break;
            }
            if vlen >= CAP {
                return self.find_class_ops_slow(start, pick);
            }
            visited[vlen] = cur;
            vlen += 1;
            let Some(o) = self.arena.get(cur) else {
                continue;
            };
            match &o.data {
                ObjectData::Class(cd) => {
                    if let Some(v) = pick(cd.ops) {
                        return Some(v);
                    }
                    for b in &cd.bases {
                        if sp >= CAP {
                            return self.find_class_ops_slow(start, pick);
                        }
                        stack[sp] = *b;
                        sp += 1;
                    }
                }
                _ => {
                    if let Some(meta) = o.meta {
                        if sp >= CAP {
                            return self.find_class_ops_slow(start, pick);
                        }
                        stack[sp] = meta;
                        sp += 1;
                    }
                }
            }
        }
        None
    }

    pub(super) fn find_class_ops_slow<T: Copy>(&self, start: ObjId, pick: fn(&ClassOps) -> Option<T>) -> Option<T> {
        let mut stack = vec![start];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cur) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            if visited.len() >= 256 {
                break;
            }
            visited.push(cur);
            let Some(o) = self.arena.get(cur) else {
                continue;
            };
            match &o.data {
                ObjectData::Class(cd) => {
                    if let Some(v) = pick(cd.ops) {
                        return Some(v);
                    }
                    for b in &cd.bases {
                        stack.push(*b);
                    }
                }
                _ => {
                    if let Some(meta) = o.meta {
                        stack.push(meta);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn ensure_valid(&self, id: ObjId) -> Result<(), TjsThrow> {
        match self.arena.get(id) {
            None => Err(TjsThrow::error("dangling object handle")),
            Some(o) if o.invalidated => Err(TjsThrow::error("invalid object")),
            Some(_) => Ok(()),
        }
    }

    pub fn is_instance_of_named(&self, value: &Value, name: &str) -> bool {
        self.is_instance_named(value, name)
    }

    pub fn own_host_id(&self, id: ObjId) -> ObjId {
        self.raw_host(id)
    }

    pub(super) fn raw_host(&self, id: ObjId) -> ObjId {
        if let Some(o) = self.arena.get(id) {
            match &o.data {
                ObjectData::Closure(fo) => {
                    if let Some(c) = fo.canonical {
                        return c;
                    }
                }
                ObjectData::Class(cd) => {
                    if let Some(c) = cd.canonical {
                        return c;
                    }
                }
                _ => {}
            }
        }
        id
    }

    pub fn mark_prop_sticky(&mut self, id: ObjId, name: &str) {
        self.sticky_props.insert((id, name.to_string()));
    }

    pub fn is_prop_sticky(&self, id: ObjId, name: &str) -> bool {
        !self.sticky_props.is_empty() && self.sticky_props.contains(&(id, name.to_string()))
    }

    pub fn set_member_hidden(&mut self, id: ObjId, name: &str, hidden: bool) {
        let key = (self.raw_host(id), name.to_string());
        if hidden {
            self.hidden_props.insert(key);
        } else {
            self.hidden_props.remove(&key);
        }
    }

    pub fn is_member_hidden(&self, id: ObjId, name: &str) -> bool {
        !self.hidden_props.is_empty()
            && self
                .hidden_props
                .contains(&(self.raw_host(id), name.to_string()))
    }

    pub fn function_bound_this(&self, v: &Value) -> Option<ObjId> {
        let Value::Object(id) = v else { return None };
        match self.arena.get(*id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => fo.this_obj,
            Some(ObjectData::NativeFunction { this_obj, .. }) => *this_obj,
            _ => None,
        }
    }

    /// Member read used by scriptsEx.propGet: distinguishes an existing void
    /// member/dictionary fallback from a missing member, and honours ignoreprop.
    pub fn get_prop_checked(
        &mut self,
        receiver: &Value,
        name: &str,
        ignoreprop: bool,
        must_exist: bool,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                if self.is_legacy_proxy(id) {
                    let g = self.globals;
                    let caller = self.current_this.last().copied().unwrap_or(g);
                    if let Some(v) = self.get_prop_checked(
                        &Value::Object(caller),
                        name,
                        ignoreprop,
                        must_exist,
                    )? {
                        return Ok(Some(v));
                    }
                    if caller != g {
                        return self.get_prop_checked(
                            &Value::Object(g),
                            name,
                            ignoreprop,
                            must_exist,
                        );
                    }
                    return Ok(None);
                }
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    if ignoreprop {
                        match &hit.slot {
                            PropSlot::Data(v) => return Ok(Some(v.clone())),
                            PropSlot::Accessor { get, set, .. } => {
                                let v = self.accessor_raw_value(id, *get, *set);
                                return Ok(Some(v));
                            }
                            _ => {}
                        }
                    }
                    return Ok(Some(self.member_get(id, hit)?));
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(Some(v));
                    }
                }
                if !ignoreprop {
                    if let Some(v) = self.missing_get(id, name)? {
                        return Ok(Some(v));
                    }
                }
                if !must_exist && self.is_dictionary_object(id) {
                    return Ok(Some(Value::Void));
                }
                Ok(None)
            }
            Value::String(_) | Value::Octet(_) => {
                Ok(Some(self.get_prop_value(receiver, name)?))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            _ => Err(TjsThrow::error("cannot convert to Object")),
        }
    }

    /// Member write used by scriptsEx.propSet (flags encoded in booleans).
    pub fn set_prop_checked(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
        ensure: bool,
        ignoreprop: bool,
        hidden: bool,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if ignoreprop {
            let host = self.raw_host(id);
            let exists = self
                .arena
                .get(host)
                .map(|o| o.props.contains_key(name))
                .unwrap_or(false);
            if !ensure && !exists {
                return Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)));
            }
            if let Some(o) = self.arena.get_mut(host) {
                o.props.insert(name.to_string(), PropSlot::Data(val));
            }
            self.set_member_hidden(host, name, hidden);
            return Ok(());
        }
        if !ensure {
            let exists = self
                .arena
                .get(id)
                .map(|o| o.props.contains_key(name))
                .unwrap_or(false)
                || self.resolve_member(id, name)?.is_some();
            if !exists && !self.call_missing.contains(&id) {
                return Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)));
            }
        }
        self.set_prop_value(target, name, val)?;
        self.set_member_hidden(id, name, hidden);
        Ok(())
    }

    /// PropGetByNum-style read used by scriptsEx.propGet.
    pub fn get_index_checked(
        &mut self,
        target: &Value,
        idx: &Value,
        ignoreprop: bool,
        must_exist: bool,
    ) -> Result<Option<Value>, TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if let Some(len) = self.array_len_of(id) {
            match idx {
                Value::Integer(n) => {
                    if *n >= 0 && (*n as usize) < len {
                        if let Some(v) = self.array_get_exact(id, *n as usize) {
                            return Ok(Some(v));
                        }
                    }
                    return Ok(Some(Value::Void));
                }
                _ => {
                    let key = ops::to_string(idx);
                    return self.get_prop_checked(target, &key, ignoreprop, must_exist);
                }
            }
        }
        let key = ops::to_string(idx);
        self.get_prop_checked(target, &key, ignoreprop, must_exist)
    }

    /// PropSetByNum-style write used by scriptsEx.propSet.
    pub fn set_index_checked(
        &mut self,
        target: &Value,
        idx: &Value,
        val: Value,
        ensure: bool,
        ignoreprop: bool,
        hidden: bool,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if self.array_len_of(id).is_some() {
            self.set_index(target, idx, val)?;
            return Ok(());
        }
        let key = ops::to_string(idx);
        self.set_prop_checked(target, &key, val, ensure, ignoreprop, hidden)
    }

    /// Whether an own data slot can be returned directly by the
    /// LoadThisMember fast path without property-object/getter binding.
    pub(super) fn fast_member_readable(&self, v: &Value) -> bool {
        match v {
            Value::Object(id) => match self.arena.get(*id).map(|o| &o.data) {
                Some(ObjectData::Native(store)) => !store
                    .components
                    .iter()
                    .any(|c| std::ptr::eq(c.class, &PROPERTY_OBJ_CLASS)),
                Some(ObjectData::Closure(fo)) => match &fo.code {
                    FunctionCode::Legacy(ctx) => ctx.context_type != LegacyContextType::Property,
                    _ => true,
                },
                _ => true,
            },
            _ => true,
        }
    }

    pub fn get_prop_value(&mut self, receiver: &Value, name: &str) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                let own_slot = match self.arena.get(id).and_then(|o| o.props.get(name)) {
                    Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_)) => {
                        return Ok(v.clone());
                    }
                    Some(_) => true,
                    None => false,
                };
                let hit = if own_slot {
                    self.resolve_member(id, name)?
                } else {
                    self.resolve_member_no_own(id, name)?
                };
                if let Some(hit) = hit {
                    return self.member_get(id, hit);
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(v);
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(v);
                }
                Ok(Value::Void)
            }
            Value::String(s) => {
                if name == "length" {
                    Ok(Value::Integer(s.chars().count() as i64))
                } else {
                    Ok(Value::Void)
                }
            }
            Value::Octet(b) => {
                if name == "length" {
                    Ok(Value::Integer(b.len() as i64))
                } else if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    let n = octet_atoi(name);
                    if n < 0 || n as usize >= b.len() {
                        Err(TjsThrow::error("range error"))
                    } else {
                        Ok(Value::Integer(b[n as usize] as i64))
                    }
                } else {
                    Err(TjsThrow::error(format!("member '{}' not found", name)))
                }
            }
            _ => Ok(Value::Void),
        }
    }

    /// `this.<name>` with TJS2 `this-proxy` semantics: when `this` does not
    /// have the member, fall back to the global object (unless `this` IS the
    /// global object).
    pub(super) fn get_this_member(&mut self, this: ObjId, name: &str) -> Result<Value, TjsThrow> {
        self.ensure_valid(this)?;
        let own_slot = match self.arena.get(this).and_then(|o| o.props.get(name)) {
            Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_)) => return Ok(v.clone()),
            Some(_) => true,
            None => false,
        };
        let hit = if own_slot {
            self.resolve_member(this, name)?
        } else {
            self.resolve_member_no_own(this, name)?
        };
        if let Some(hit) = hit {
            return self.member_get(this, hit);
        }
        if self.dict_global_fallback == 0 && crate::dictionary::is_dictionary_object(self, this) {
            // tTJSDictionary Object's PropGet succeeds with void for missing
            // members, so a context object used by Scripts.eval resolves
            // unknown identifiers to void without falling back to global.
            return Ok(Value::Void);
        }
        if this != self.globals {
            if let Some(hit) = self.resolve_member(self.globals, name)? {
                let g = self.globals;
                return self.member_get(g, hit);
            }
        }
        if let Some(h) = self.find_class_ops(this, |o| o.get_member) {
            if let Some(v) = h(self, this, name)? {
                return Ok(v);
            }
        }
        if let Some(v) = self.missing_get(this, name)? {
            return Ok(v);
        }
        Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)))
    }

    /// Raw member read (`GPDS` / `GPIS` / `&`): returns the stored member value
    /// without invoking property objects; accessor slots yield a `Property`
    /// value that keeps the getter/setter pair.
    pub(super) fn raw_get_member(
        &mut self,
        receiver: &Value,
        name: &str,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if self.is_legacy_proxy(id) {
                    return self.raw_get_member(&Value::Object(caller_this), name, caller_this);
                }
                if let Some(hit) = self.resolve_member(id, name)? {
                    match &hit.slot {
                        PropSlot::Data(v) => return Ok(v.clone()),
                        PropSlot::Accessor { get, set, .. } => {
                            return Ok(self.accessor_raw_value(id, *get, *set));
                        }
                        _ => return self.member_get(id, hit),
                    }
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(v);
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(v);
                }
                if self.is_dictionary_object(id) {
                    return Ok(Value::Void);
                }
                Err(TjsThrow::error(format!(
                    "Member \"{}\" does not exist",
                    name
                )))
            }
            Value::String(_) | Value::Octet(_) => self.get_prop_value(receiver, name),
            Value::Null => Err(TjsThrow::error("null access")),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    pub(super) fn raw_get_index(
        &mut self,
        receiver: &Value,
        idx: &Value,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Value::Integer(n) = idx {
                    if let Some(len) = self.array_len_of(id) {
                        if *n >= 0 && (*n as usize) < len {
                            if let Some(v) = self.array_get_exact(id, *n as usize) {
                                return Ok(v);
                            }
                        }
                        return Ok(Value::Void);
                    }
                }
                let key = ops::to_string(idx);
                self.raw_get_member(receiver, &key, caller_this)
            }
            _ => self.raw_get_member(receiver, &ops::to_string(idx), caller_this),
        }
    }

    /// Existence-aware member lookup for `typeof`: `None` means the member
    /// was not found (`"undefined"`), `Some(Void)` is an existing void member
    /// (`"void"`), matching `TypeOfMemberDirect`'s `TJS_E_MEMBERNOTFOUND`
    /// handling in the reference VM.
    pub(super) fn lookup_member_exist(
        &mut self,
        receiver: &Value,
        name: &str,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    return Ok(Some(self.member_get(id, hit)?));
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(Some(v));
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(Some(v));
                }
                Ok(None)
            }
            Value::String(s) => {
                if name == "length" {
                    Ok(Some(Value::Integer(s.chars().count() as i64)))
                } else {
                    Ok(None)
                }
            }
            Value::Octet(b) => {
                if name == "length" {
                    Ok(Some(Value::Integer(b.len() as i64)))
                } else if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    let n = octet_atoi(name);
                    if n >= 0 && (n as usize) < b.len() {
                        Ok(Some(Value::Integer(b[n as usize] as i64)))
                    } else {
                        Ok(None)
                    }
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn lookup_this_member_exist(
        &mut self,
        this: ObjId,
        name: &str,
    ) -> Result<Option<Value>, TjsThrow> {
        self.ensure_valid(this)?;
        if let Some(hit) = self.resolve_member(this, name)? {
            return Ok(Some(self.member_get(this, hit)?));
        }
        if this != self.globals {
            if let Some(hit) = self.resolve_member(self.globals, name)? {
                let g = self.globals;
                return Ok(Some(self.member_get(g, hit)?));
            }
        }
        if let Some(h) = self.find_class_ops(this, |o| o.get_member) {
            if let Some(v) = h(self, this, name)? {
                return Ok(Some(v));
            }
        }
        if let Some(v) = self.missing_get(this, name)? {
            return Ok(Some(v));
        }
        Ok(None)
    }

    /// Raw member write bypassing property accessors (`TJS_IGNOREPROP`).
    pub(super) fn set_prop_ignore(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(TjsThrow::error("cannot set property on a non-object"));
        };
        let raw = *id;
        let host = self.deref_self_bound(raw);
        self.ensure_valid(host)?;
        // Installing a property object onto a self-bound receiver (`Layer.font`)
        // must land on the underlying object (reference property context
        // ObjThis=NULL), so accesses through the self-bound reference supply
        // the Font itself as `this`.
        let val = if host != raw {
            match &val {
                Value::Object(pid) if self.is_property_object(*pid) => {
                    self.bind_property_this(*pid, None)
                }
                _ => val,
            }
        } else {
            val
        };
        if let Some(o) = self.arena.get_mut(host) {
            match o.props.get_mut(name) {
                Some(slot) => *slot = PropSlot::Data(val),
                None => {
                    o.props.insert(name.to_string(), PropSlot::Data(val));
                }
            }
        }
        Ok(())
    }

    pub(super) fn lookup_index_exist(
        &mut self,
        receiver: &Value,
        idx: &Value,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                // Array items are stored in ArrayState; check bounds so an
                // existing void element stays distinct from a missing index.
                if let Ok(st) = self.native_state::<crate::array::ArrayState>(id) {
                    if let Value::Integer(i) = idx {
                        if *i >= 0 && (*i as usize) < st.items.len() {
                            return Ok(Some(st.items[*i as usize].clone()));
                        }
                        return Ok(None);
                    }
                }
                if let Some(f) = self.find_class_ops(id, |o| o.get_index) {
                    let v = f(self, id, idx)?;
                    return Ok(if v.is_void() { None } else { Some(v) });
                }
                let key = ops::to_string(idx);
                self.lookup_member_exist(receiver, &key)
            }
            Value::String(s) => {
                if let Some(i) = index_to_usize(idx) {
                    Ok(s.chars().nth(i).map(|c| Value::string(c.to_string())))
                } else {
                    Ok(None)
                }
            }
            Value::Octet(b) => {
                let n = match idx {
                    Value::Integer(i) => Some(*i),
                    Value::Real(r) => Some(*r as i64),
                    Value::String(s) => {
                        let t: &str = s;
                        if t == "length" {
                            return Ok(Some(Value::Integer(b.len() as i64)));
                        }
                        if t.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            Some(octet_atoi(t))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match n {
                    Some(n) if n >= 0 && (n as usize) < b.len() => {
                        Ok(Some(Value::Integer(b[n as usize] as i64)))
                    }
                    Some(_) => Ok(None),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn set_on_object(&mut self, id: ObjId, name: &str, val: Value) -> Result<(), TjsThrow> {
        // Self-bound references (`Layer.font`): writes land on the target and
        // hooks run with the target as `this`.
        let self_this = self.self_bound_target(id);
        let id = self_this.unwrap_or(id);
        self.ensure_valid(id)?;
        if !self.sticky_props.is_empty() && self.sticky_props.contains(&(id, name.to_string())) {
            return Ok(());
        }
        enum OwnSet {
            None,
            Hook(Value),
            Accessor(Option<AccessorSetter>),
        }
        // Fast path: update an existing own slot in place (no key alloc).
        let mut own = OwnSet::None;
        if let Some(o) = self.arena.get_mut(id) {
            if let Some(slot) = o.props.get_mut(name) {
                match slot {
                    PropSlot::Data(v) => match v {
                        Value::Object(_) => {
                            own = OwnSet::Hook(v.clone());
                        }
                        _ => {
                            *v = val;
                            return Ok(());
                        }
                    },
                    PropSlot::Accessor { set, .. } => {
                        own = OwnSet::Accessor(*set);
                    }
                    PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                        *slot = PropSlot::Data(val);
                        return Ok(());
                    }
                }
            }
        }
        let this = self.effective_class_this(id);
        match own {
            OwnSet::None => {}
            OwnSet::Accessor(set) => return self.call_setter(this, set, val, name),
            OwnSet::Hook(existing) => {
                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &existing) {
                    let sel = pthis.unwrap_or(this);
                    return legacy::call_legacy_property_set(self, &pctx, sel, val);
                }
                if let Value::Object(pid) = &existing {
                    if self.is_property_object(*pid) {
                        let sel = self.property_object_this(*pid).unwrap_or(this);
                        return self.property_object_set(*pid, sel, val);
                    }
                }
                if let Some(o) = self.arena.get_mut(id) {
                    if let Some(slot) = o.props.get_mut(name) {
                        *slot = PropSlot::Data(val);
                    }
                }
                return Ok(());
            }
        }
        if let Some(hit) = self.resolve_member(id, name)? {
            let from_class = hit.from_class;
            match hit.slot {
                PropSlot::Accessor { set, .. } => {
                    return self.call_setter(this, set, val, name);
                }
                PropSlot::Data(existing) => {
                    if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &existing) {
                        let sel = pthis.unwrap_or(this);
                        return legacy::call_legacy_property_set(self, &pctx, sel, val);
                    }
                    if let Value::Object(pid) = &existing {
                        if self.is_property_object(*pid) {
                            if from_class && !self.is_class_object(id) {
                                return self.property_object_set_as(*pid, this, val);
                            }
                            let sel = self.property_object_this(*pid).unwrap_or(this);
                            return self.property_object_set(*pid, sel, val);
                        }
                    }
                    // Inherited non-accessor data value: property assignment
                    // creates/updates an own member on the instance.
                    if let Some(o) = self.arena.get_mut(id) {
                        match o.props.get_mut(name) {
                            Some(slot) => *slot = PropSlot::Data(val),
                            None => {
                                o.props.insert(name.to_string(), PropSlot::Data(val));
                            }
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.missing_set(id, name, val.clone())? {
            return Ok(());
        }
        if let Some(o) = self.arena.get_mut(id) {
            match o.props.get_mut(name) {
                Some(slot) => *slot = PropSlot::Data(val),
                None => {
                    o.props.insert(name.to_string(), PropSlot::Data(val));
                }
            }
        }
        Ok(())
    }

    /// Call the TJS2 "missing" method for a property get (returns None when
    /// the hook is disabled or reports failure).
    pub(crate) fn missing_get(&mut self, id: ObjId, name: &str) -> Result<Option<Value>, TjsThrow> {
        if !self.call_missing.contains(&id) || self.missing_busy.contains(&id) {
            return Ok(None);
        }
        if self.resolve_member(id, "missing")?.is_none() {
            return Ok(None);
        }
        self.missing_busy.insert(id);
        let prop = self.new_simple_prop(Value::Void);
        let r = self.call_method(
            Value::Object(id),
            "missing",
            vec![
                Value::Integer(0),
                Value::string(name.to_string()),
                Value::Object(prop),
            ],
        );
        self.missing_busy.remove(&id);
        let v = r?;
        if ops::truthy(&v) {
            Ok(Some(self.simple_prop_get(prop).unwrap_or(Value::Void)))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn missing_set(&mut self, id: ObjId, name: &str, val: Value) -> Result<bool, TjsThrow> {
        if !self.call_missing.contains(&id) || self.missing_busy.contains(&id) {
            return Ok(false);
        }
        if self.resolve_member(id, "missing")?.is_none() {
            return Ok(false);
        }
        self.missing_busy.insert(id);
        let prop = self.new_simple_prop(val);
        let r = self.call_method(
            Value::Object(id),
            "missing",
            vec![
                Value::Integer(1),
                Value::string(name.to_string()),
                Value::Object(prop),
            ],
        );
        self.missing_busy.remove(&id);
        let v = r?;
        Ok(ops::truthy(&v))
    }
}
