//! Class construction, inheritance and class member registration.

use super::*;

impl Vm {
    pub(super) fn class_chain_has_name(&self, start: ObjId, name: &str) -> bool {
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
            if let ObjectData::Class(cd) = &o.data {
                if cd.name == name {
                    return true;
                }
                if let Some(def) = cd.native {
                    if def.name == name {
                        return true;
                    }
                }
                for b in &cd.bases {
                    stack.push(*b);
                }
            }
        }
        false
    }

    /// Construct a new instance / call a constructor value (public wrapper for plugins).
    pub fn new_value(&mut self, callee: Value, args: Vec<Value>) -> Result<Value, TjsThrow> {
        let id = match callee {
            Value::Object(id) => self.deref_self_bound(id),
            _ => {
                return Err(TjsThrow::error("not a constructor"));
            }
        };
        enum Target {
            Closure(FunctionObject),
            Class,
            Native(NativeMethodFn),
        }
        let target = match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => Some(Target::Closure(fo.clone())),
            Some(ObjectData::Class(_)) => Some(Target::Class),
            Some(ObjectData::NativeFunction { func, .. }) => Some(Target::Native(*func)),
            _ => None,
        };
        match target {
            Some(Target::Closure(fo)) => match fo.code.clone() {
                FunctionCode::Reg(proto) => {
                    let obj = self.alloc_obj(ScriptObject::plain());
                    let r = self.invoke(&proto, Some(obj), fo.super_class, args, Some(id))?;
                    if let Value::Object(rid) = r {
                        return Ok(Value::Object(rid));
                    }
                    Ok(Value::Object(obj))
                }
                FunctionCode::Legacy(ctx) => {
                    if ctx.context_type != LegacyContextType::Class {
                        return Err(TjsThrow::error("not a constructor"));
                    }
                    let class_obj = fo.canonical.unwrap_or(id);
                    let dsp = self.alloc_obj(ScriptObject::plain());
                    legacy::exec_legacy(self, ctx.clone(), Some(dsp), Vec::new(), 0, Some(class_obj))?;
                    // Constructor is the class context's member named after the
                    // class (looked up through the super class proxy if needed).
                    let ctor_name = ctx.name.clone();
                    if let Some(hit) = self.resolve_member(id, &ctor_name)? {
                        match hit.slot {
                            PropSlot::Data(v) => {
                                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                                    let prop_this = pthis.unwrap_or(dsp);
                                    let f = legacy::call_legacy_property_get(self, &pctx, prop_this)?;
                                    if !matches!(f, Value::Void) {
                                        let _ = self.call_value_out(f, Some(dsp), args)?;
                                    }
                                } else if let Value::Object(pid) = &v {
                                    if self.is_property_object(*pid) {
                                        let prop_this = self.property_object_this(*pid).unwrap_or(dsp);
                                        let f = self.property_object_get(*pid, prop_this)?;
                                        if !matches!(f, Value::Void) {
                                            let _ = self.call_value_out(f, Some(dsp), args)?;
                                        }
                                    } else if !matches!(v, Value::Null) {
                                        let _ = self.call_value_out(v, Some(dsp), args)?;
                                    }
                                } else if !matches!(v, Value::Null) {
                                    let _ = self.call_value_out(v, Some(dsp), args)?;
                                }
                            }
                            PropSlot::Accessor { get, .. } => {
                                let f = self.call_getter(dsp, get)?;
                                let _ = self.call_value_out(f, Some(dsp), args)?;
                            }
                            _ => {}
                        }
                    }
                    Ok(Value::Object(dsp))
                }
            },
            Some(Target::Class) => self.construct_class(id, args),
            Some(Target::Native(func)) => {
                let obj = self.alloc_obj(ScriptObject::plain());
                let r = func(self, obj, &args)?;
                if let Value::Object(rid) = r {
                    Ok(Value::Object(rid))
                } else {
                    Ok(Value::Object(obj))
                }
            }
            None => Err(TjsThrow::error("not a constructor")),
        }
    }

    /// Initialise legacy base classes on an existing instance, mirroring
    /// reference class-context prologue codegen `CHGTHIS base, %-1; CALL base`
    /// (see `tTJSInterCodeGen::CreateExtendsExprCode`). Mixed-in base classes
    /// compiled from runtime TJS source store field initialisers and member
    /// copying only in their legacy class contexts, so a derived class built
    /// by the stack compiler must execute those base contexts on the instance.
    pub(super) fn init_legacy_bases_on_this(
        &mut self,
        bases: &[ObjId],
        this_id: ObjId,
        visited: &mut Vec<ObjId>,
    ) -> Result<(), TjsThrow> {
        for &b in bases {
            if visited.contains(&b) || visited.len() >= 256 {
                continue;
            }
            visited.push(b);
            enum Kind {
                Legacy(Rc<LegacyContext>, ObjId),
                Stack(ClassData),
            }
            let kind = match self.arena.get(b).map(|o| &o.data) {
                Some(ObjectData::Closure(fo)) => match &fo.code {
                    FunctionCode::Legacy(ctx)
                        if ctx.context_type == LegacyContextType::Class =>
                    {
                        Some(Kind::Legacy(ctx.clone(), fo.canonical.unwrap_or(b)))
                    }
                    _ => None,
                },
                Some(ObjectData::Class(scd)) => Some(Kind::Stack((**scd).clone())),
                _ => None,
            };
            match kind {
                Some(Kind::Legacy(ctx, class_obj)) => {
                    legacy::exec_legacy(
                        self,
                        ctx,
                        Some(this_id),
                        Vec::new(),
                        0,
                        Some(class_obj),
                    )?;
                }
                Some(Kind::Stack(scd)) => {
                    self.init_legacy_bases_on_this(&scd.bases, this_id, visited)?;
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Copy class-defined members of a single stack-compiled class onto an
    /// instance, matching legacy class-context REGMEMBER semantics.
    pub(super) fn copy_class_members_to(&mut self, cid: ObjId, this_id: ObjId) {
        let entries: Vec<(String, PropSlot)> = match self.arena.get(cid) {
            Some(o) => o
                .props
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            None => return,
        };
        for (name, slot) in entries {
            match slot {
                PropSlot::Data(v) => {
                    let bound = self.bind_member_value(this_id, v);
                    if let Some(o) = self.arena.get_mut(this_id) {
                        o.props.insert(name, PropSlot::Data(bound));
                    }
                }
                PropSlot::Accessor { .. } => {
                    if let Some(o) = self.arena.get_mut(this_id) {
                        o.props.remove(&name);
                    }
                }
                _ => {}
            }
        }
    }

    /// Register class members and run class-body initialisers base-first.
    /// Mirrors the reference layout: a base class registers its members and
    /// initialises its fields before the derived class registers its members
    /// (so derived accessors override base field values) and runs its own
    /// initialiser.
    pub(super) fn init_stack_class_chain(&mut self, class_id: ObjId, this_id: ObjId) -> Result<(), TjsThrow> {
        fn walk(vm: &Vm, cid: ObjId, order: &mut Vec<ObjId>, visited: &mut Vec<ObjId>) {
            if visited.contains(&cid) || visited.len() >= 256 {
                return;
            }
            visited.push(cid);
            let bases: Vec<ObjId> = match vm.arena.get(cid).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.bases.clone(),
                _ => return,
            };
            for b in bases {
                walk(vm, b, order, visited);
            }
            order.push(cid);
        }
        let mut order = Vec::new();
        let mut visited = Vec::new();
        walk(self, class_id, &mut order, &mut visited);
        for cid in order {
            self.copy_class_members_to(cid, this_id);
            let init = match self.arena.get(cid).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.init,
                _ => None,
            };
            let Some(id) = init else { continue };
            let fo = match self.arena.get(id).map(|o| &o.data) {
                Some(ObjectData::Closure(fo)) => fo.clone(),
                _ => continue,
            };
            if let FunctionCode::Reg(proto) = fo.code {
                self.invoke(&proto, Some(this_id), fo.super_class, Vec::new(), Some(id))?;
            }
        }
        Ok(())
    }

    /// Initialise class members / native instance state on an existing
    /// object (tTJSNativeClass::FuncCall(membername == NULL) and legacy
    /// `CHGTHIS base, this; CALL base` base-class initialisation).
    pub(crate) fn class_init_on_this(
        &mut self,
        class_id: ObjId,
        cd: &ClassData,
        this_id: ObjId,
    ) -> Result<(), TjsThrow> {
        self.ensure_valid(this_id)?;
        let mut resolved = Vec::new();
        self.ensure_stack_class_bases(class_id, this_id, &mut resolved)?;
        let updated = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(c)) => (**c).clone(),
            _ => cd.clone(),
        };
        let cd = &updated;
        let mut visited_bases = vec![class_id];
        self.init_legacy_bases_on_this(&cd.bases, this_id, &mut visited_bases)?;
        self.init_stack_class_chain(class_id, this_id)?;
        let mut native_defs: Vec<&'static NativeClassDef> = Vec::new();
        let mut fields: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        let mut stack: Vec<ObjId> = vec![class_id];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cid) = stack.pop() {
            if visited.contains(&cid) || visited.len() >= 256 {
                continue;
            }
            visited.push(cid);
            let Some(o) = self.arena.get(cid) else {
                continue;
            };
            if let ObjectData::Class(scd) = &o.data {
                names.push(scd.name.clone());
                fields.extend(scd.fields.iter().cloned());
                if let Some(def) = scd.native {
                    if !native_defs.iter().any(|d| std::ptr::eq(*d, def)) {
                        native_defs.push(def);
                    }
                }
                for b in &scd.bases {
                    stack.push(*b);
                }
            }
        }
        if !native_defs.is_empty() {
            if let Some(o) = self.arena.get_mut(this_id) {
                if matches!(o.data, ObjectData::None) {
                    o.data = ObjectData::Native(NativeStore::new());
                }
            }
            for def in native_defs.iter().rev() {
                let already = match self.arena.get(this_id).map(|o| &o.data) {
                    Some(ObjectData::Native(store)) => store
                        .components
                        .iter()
                        .any(|c| std::ptr::eq(c.class, *def)),
                    _ => false,
                };
                if !already {
                    if let Some(mk) = def.make_state {
                        let comp = NativeComponent {
                            class: def,
                            state: mk(),
                        };
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if let ObjectData::Native(store) = &mut o.data {
                                store.components.push(comp);
                            }
                        }
                    }
                }
            }
        }
        if let Some(o) = self.arena.get_mut(this_id) {
            for name in names {
                if !o.class_names.contains(&name) {
                    o.class_names.push(name);
                }
            }
            for f in fields {
                o.props
                    .entry(f)
                    .or_insert(PropSlot::Data(Value::Void));
            }
            if o.meta.is_none() {
                o.meta = Some(class_id);
            }
        }
        if cd.native.is_none() {
            // A script class mixed into a legacy instance must become the
            // instance's meta class even if a native base already set it
            // (native base `FuncCall(NULL)` registers native state only).
            let target_meta = cd.canonical.unwrap_or(class_id);
            let current = self.arena.get(this_id).and_then(|o| o.meta);
            let current_native = current
                .and_then(|m| self.arena.get(m))
                .map(|o| matches!(&o.data, ObjectData::Class(c) if c.native.is_some()))
                .unwrap_or(false);
            if current != Some(target_meta) && (current.is_none() || current_native) {
                if let Some(o) = self.arena.get_mut(this_id) {
                    o.meta = Some(target_meta);
                }
            }
        }
        Ok(())
    }

    pub(super) fn class_template(&self, idx: u32) -> Result<ClassTemplate, TjsThrow> {
        self.program
            .classes
            .get(idx as usize)
            .cloned()
            .ok_or_else(|| TjsThrow::error("internal error: bad class index"))
    }

    pub(super) fn build_class_object(
        &mut self,
        tpl: &ClassTemplate,
        bases: Vec<ObjId>,
    ) -> Result<ObjId, TjsThrow> {
        let primary = bases.first().copied();
        let mut props: PropMap = PropMap::default();
        for (name, fi) in &tpl.methods {
            let proto = self.program.function(*fi).ok_or_else(|| {
                TjsThrow::error("internal error: bad method function index")
            })?;
            let fid = self.make_stack_closure(proto, primary);
            props.insert(name.clone(), PropSlot::Data(Value::Object(fid)));
        }
        for p in &tpl.properties {
            let get = match p.getter {
                Some(fi) => {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property getter index")
                    })?;
                    let id = self.make_stack_closure(proto, primary);
                    Some(AccessorGetter::Script(id))
                }
                None => None,
            };
            let set = match p.setter {
                Some(fi) => {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property setter index")
                    })?;
                    let id = self.make_stack_closure(proto, primary);
                    Some(AccessorSetter::Script(id))
                }
                None => None,
            };
            props.insert(
                p.name.clone(),
                PropSlot::Accessor { get, set, is_static: false },
            );
        }
        let init = match tpl.init {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad class init index")
                })?;
                Some(self.make_stack_closure(proto, primary))
            }
            None => None,
        };
        let ctor = match tpl.ctor {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad constructor index")
                })?;
                // The constructor is an ordinary method named after the
                // class, so `super.BaseClassName(...)` can call it.
                let cid = self.make_stack_closure(proto.clone(), primary);
                let fo = FunctionObject {
                    code: FunctionCode::Reg(proto),
                    this_obj: None,
                    super_class: primary,
                    canonical: Some(cid),
                };
                props.insert(tpl.name.clone(), PropSlot::Data(Value::Object(cid)));
                Some(fo)
            }
            None => None,
        };
        let base_init = match tpl.base_init {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad class base function index")
                })?;
                Some(self.make_stack_closure(proto, None))
            }
            None => None,
        };
        let bases_resolved = base_init.is_none();
        let cd = ClassData {
            name: tpl.name.clone(),
            bases,
            base_init,
            bases_resolved,
            bases_resolving: false,
            ctor,
            init,
            fields: tpl.fields.clone(),
            native: None,
            ops: &ClassOps::EMPTY,
            this_obj: None,
            canonical: None,
        };
        Ok(self.alloc_obj(ScriptObject {
            meta: None,
            props,
            data: ObjectData::Class(Box::new(cd)),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }))
    }

    pub(super) fn bind_class_bases(&mut self, cid: ObjId, bases: Vec<ObjId>) -> Result<(), TjsThrow> {
        let primary = bases.first().copied();
        let mut child_ids: Vec<ObjId> = Vec::new();
        {
            let Some(o) = self.arena.get_mut(cid) else {
                return Err(TjsThrow::error(
                    "cannot bind base classes: invalid class object",
                ));
            };
            match &mut o.data {
                ObjectData::Class(cd) => {
                    cd.bases = bases;
                    if let Some(ctor) = &mut cd.ctor {
                        ctor.super_class = primary;
                    }
                    if let Some(init_id) = cd.init {
                        child_ids.push(init_id);
                    }
                }
                _ => {
                    return Err(TjsThrow::error(
                        "cannot bind base classes: value is not a class object",
                    ))
                }
            }
            collect_closure_children(&o.props, &mut child_ids);
        }
        let mut visited: Vec<ObjId> = vec![cid];
        while let Some(id) = child_ids.pop() {
            if visited.contains(&id) {
                continue;
            }
            visited.push(id);
            let mut next: Vec<ObjId> = Vec::new();
            if let Some(o) = self.arena.get_mut(id) {
                if let ObjectData::Closure(fo) = &mut o.data {
                    fo.super_class = primary;
                }
                collect_closure_children(&o.props, &mut next);
            }
            child_ids.extend(next);
        }
        Ok(())
    }

    pub(super) fn make_stack_closure(
        &mut self,
        proto: Rc<FunctionProto>,
        super_class: Option<ObjId>,
    ) -> ObjId {
        let fo = FunctionObject {
            code: FunctionCode::Reg(proto.clone()),
            this_obj: None,
            super_class,
            canonical: None,
        };
        let id = self.alloc_obj(ScriptObject::closure(fo));
        for (name, child_idx) in proto.nested_decls.clone() {
            if let Some(child_proto) = self.program.function(child_idx) {
                let child_id = self.make_stack_closure(child_proto, super_class);
                if let Some(o) = self.arena.get_mut(id) {
                    o.props
                        .insert(name, PropSlot::Data(Value::Object(child_id)));
                }
            }
        }
        for p in proto.nested_props.clone() {
            let get = p
                .getter
                .and_then(|fi| self.make_property_part_closure(fi, super_class))
                .map(AccessorGetter::Script);
            let set = p
                .setter
                .and_then(|fi| self.make_property_part_closure(fi, super_class))
                .map(AccessorSetter::Script);
            let pid = self.new_property_object(get, set, None);
            if let Some(o) = self.arena.get_mut(id) {
                o.props
                    .insert(p.name, PropSlot::Data(Value::Object(pid)));
            }
        }
        id
    }

    pub(super) fn make_property_part_closure(
        &mut self,
        fi: u32,
        super_class: Option<ObjId>,
    ) -> Option<ObjId> {
        let proto = self.program.function(fi)?;
        let fo = FunctionObject {
            code: FunctionCode::Reg(proto),
            this_obj: None,
            super_class,
            canonical: None,
        };
        Some(self.alloc_obj(ScriptObject::closure(fo)))
    }

    pub(super) fn resolve_stack_class_bases(&mut self, class_id: ObjId, this_ctx: ObjId) -> Result<(), TjsThrow> {
        let base_init = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => {
                if cd.bases_resolving || cd.bases_resolved {
                    return Ok(());
                }
                cd.base_init
            }
            _ => None,
        };
        let Some(bid) = base_init else {
            return Ok(());
        };
        if let Some(ObjectData::Class(cd)) = self.arena.get_mut(class_id).map(|o| &mut o.data) {
            cd.bases_resolving = true;
        }
        let res = self.resolve_stack_class_bases_inner(class_id, bid, this_ctx);
        if let Some(ObjectData::Class(cd)) = self.arena.get_mut(class_id).map(|o| &mut o.data) {
            cd.bases_resolving = false;
            if res.is_ok() {
                cd.bases_resolved = true;
            }
        }
        res
    }

    pub(super) fn resolve_stack_class_bases_inner(
        &mut self,
        class_id: ObjId,
        bid: ObjId,
        this_ctx: ObjId,
    ) -> Result<(), TjsThrow> {
        let fo = match self.arena.get(bid).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => fo.clone(),
            _ => return Ok(()),
        };
        let FunctionCode::Reg(proto) = fo.code else {
            return Ok(());
        };
        let r = self.invoke(&proto, Some(this_ctx), None, Vec::new(), Some(bid))?;
        let items = match &r {
            Value::Object(aid) => self.array_items(*aid),
            _ => None,
        };
        let Some(items) = items else {
            return Err(TjsThrow::error(
                "the expression after 'extends' must evaluate to an object",
            ));
        };
        let mut bases: Vec<ObjId> = Vec::with_capacity(items.len());
        for v in items {
            match v {
                Value::Object(id) => bases.push(id),
                _ => {
                    return Err(TjsThrow::error(
                        "the expression after 'extends' must evaluate to an object",
                    ))
                }
            }
        }
        let same = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => cd.bases == bases,
            _ => true,
        };
        if !same {
            self.bind_class_bases(class_id, bases)?;
        }
        Ok(())    }

    pub(super) fn ensure_class_bases_for_lookup(&mut self, start: ObjId) -> Result<(), TjsThrow> {
        let needs = match self.arena.get(start).map(|o| (&o.data, o.meta)) {
            Some((ObjectData::Class(cd), _)) => {
                cd.base_init.is_some() && !cd.bases_resolved && !cd.bases_resolving
            }
            Some((_, Some(m))) => matches!(
                self.arena.get(m).map(|o| &o.data),
                Some(ObjectData::Class(cd))
                    if cd.base_init.is_some() && !cd.bases_resolved && !cd.bases_resolving
            ),
            _ => false,
        };
        if !needs {
            return Ok(());
        }
        let target = match self.arena.get(start).map(|o| &o.data) {
            Some(ObjectData::Class(_)) => start,
            _ => self.arena.get(start).and_then(|o| o.meta).unwrap_or(start),
        };
        let mut visited = Vec::new();
        self.ensure_stack_class_bases(target, target, &mut visited)
    }

    pub(super) fn ensure_stack_class_bases(
        &mut self,
        class_id: ObjId,
        this_ctx: ObjId,
        visited: &mut Vec<ObjId>,
    ) -> Result<(), TjsThrow> {
        if visited.contains(&class_id) || visited.len() >= 256 {
            return Ok(());
        }
        visited.push(class_id);
        let _ = this_ctx;
        self.resolve_stack_class_bases(class_id, class_id)?;
        let bases: Vec<ObjId> = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => cd.bases.clone(),
            _ => Vec::new(),
        };
        for b in bases {
            if matches!(
                self.arena.get(b).map(|o| &o.data),
                Some(ObjectData::Class(_))
            ) {
                self.ensure_stack_class_bases(b, this_ctx, visited)?;
            }
        }
        Ok(())
    }

        fn construct_class(
        &mut self,
        class_id: ObjId,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        if !matches!(
            self.arena.get(class_id).map(|o| &o.data),
            Some(ObjectData::Class(_))
        ) {
            return Err(TjsThrow::error("not a constructor"));
        }
        let inst = self.alloc_obj(ScriptObject {
            meta: Some(class_id),
            props: PropMap::default(),
            data: ObjectData::None,
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        });
        let mut base_visited = Vec::new();
        self.ensure_stack_class_bases(class_id, inst, &mut base_visited)?;
        let (own_fields, own_native, own_bases, ctor, class_name) =
            match self.arena.get(class_id).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => (
                    cd.fields.clone(),
                    cd.native,
                    cd.bases.clone(),
                    cd.ctor.clone(),
                    cd.name.clone(),
                ),
                _ => return Err(TjsThrow::error("not a constructor")),
            };
        let mut native_defs: Vec<&'static NativeClassDef> = Vec::new();
        let mut fields: Vec<String> = own_fields;
        let mut stack: Vec<ObjId> = own_bases.clone();
        if !own_bases.is_empty() {
            let mut visited: Vec<ObjId> = vec![class_id];
            while let Some(cid) = stack.pop() {
                if visited.contains(&cid) || visited.len() >= 256 {
                    continue;
                }
                visited.push(cid);
                let Some(o) = self.arena.get(cid) else {
                    continue;
                };
                if let ObjectData::Class(scd) = &o.data {
                    if let Some(def) = scd.native {
                        if !native_defs.iter().any(|d| d.name == def.name) {
                            native_defs.push(def);
                        }
                    }
                    fields.extend(scd.fields.iter().cloned());
                    for b in &scd.bases {
                        stack.push(*b);
                    }
                }
            }
        }
        if let Some(def) = own_native {
            if !native_defs.iter().any(|d| d.name == def.name) {
                native_defs.push(def);
            }
        }
        let mut store = NativeStore::new();
        for def in native_defs {
            if let Some(mk) = def.make_state {
                store.components.push(NativeComponent { class: def, state: mk() });
            }
        }
        let data = if store.components.is_empty() {
            ObjectData::None
        } else {
            ObjectData::Native(store)
        };
        let mut props: PropMap = PropMap::default();
        for f in fields {
            props.insert(f, PropSlot::Data(Value::Void));
        }
        if let Some(o) = self.arena.get_mut(inst) {
            o.props = props;
            o.data = data;
        }
        if !own_bases.is_empty() {
            let mut visited_bases = vec![class_id];
            self.init_legacy_bases_on_this(&own_bases, inst, &mut visited_bases)?;
        }
        self.init_stack_class_chain(class_id, inst)?;
        // The constructor member named after the class can be replaced at
        // runtime (e.g. PreRenderFontEx wraps KAGLayer.KAGLayer); honour the
        // current member rather than the definition-time closure. The lookup
        // follows base classes like the reference `CreateNew`, which calls
        // `FuncCall(0, Name, ..., dsp)` on the class context and lets the
        // super-class proxy find a base member with the derived class name
        // (e.g. `BGM extends BGMORIGINAL` uses BGMORIGINAL's `BGM(owner)`).
        if let Some(hit) = self.resolve_member(class_id, &class_name)? {
            let (r, _) =
                self.call_member_slot_out(class_id, hit, &class_name, args, Some(inst), true)?;
            if let Value::Object(rid) = r {
                return Ok(Value::Object(rid));
            }
            return Ok(Value::Object(inst));
        }
        if let Some(fo) = ctor {
            if let FunctionCode::Reg(proto) = fo.code {
                let r = self.invoke(&proto, Some(inst), fo.super_class, args, None)?;
                if let Value::Object(rid) = r {
                    return Ok(Value::Object(rid));
                }
            }
        } else if let Some(def) = own_native {
            if let Some(ctor) = def.construct {
                let r = ctor(self, inst, &args)?;
                if let Value::Object(rid) = r {
                    return Ok(Value::Object(rid));
                }
            }
        }
        Ok(Value::Object(inst))
    }
}
