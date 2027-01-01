//! Simple property objects, property accessors and index access.

use super::*;

impl Vm {
    /// A value carrying `ObjThis = target` itself (reference
    /// `tTJSVariant(dsp, dsp)`, e.g. `Layer.font`). Member operations treat
    /// the target as the effective `this` while resolving through `meta`.
    pub fn self_bound(&mut self, target: ObjId) -> Value {
        let mut o = ScriptObject::plain();
        o.meta = Some(target);
        o.data = ObjectData::SelfBound(target);
        Value::Object(self.alloc_obj(o))
    }

    /// Reference `tTJSVariant` carrying `ObjThis = object` itself (the `this`
    /// register is `SetObject(objthis, objthis)`): storing `this` into a member
    /// keeps the binding so later member reads run property hooks with the
    /// stored object as `this` (e.g. FontHook stores `owner.font = this`).
    /// Wrap `val` when it is exactly the current frame's `this`.
    pub(crate) fn self_bind_value(&mut self, val: Value, this_id: ObjId) -> Value {
        if let Value::Object(id) = &val {
            let id = *id;
            if id == this_id
                && !matches!(
                    self.arena.get(id).map(|o| &o.data),
                    Some(ObjectData::SelfBound(_)) | Some(ObjectData::Closure(_)) | Some(ObjectData::Class(_))
                )
            {
                return self.self_bound(id);
            }
        }
        val
    }

    /// The target object when `id` is a self-bound reference.
    pub(crate) fn self_bound_target(&self, id: ObjId) -> Option<ObjId> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::SelfBound(t)) => Some(*t),
            _ => None,
        }
    }

    /// Resolve a self-bound reference to the object it stands for.
    pub(crate) fn deref_self_bound(&self, id: ObjId) -> ObjId {
        self.self_bound_target(id).unwrap_or(id)
    }

    pub(crate) fn new_simple_prop(&mut self, value: Value) -> ObjId {
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &SIMPLE_PROP_CLASS,
            state: Box::new(SimplePropState { value }),
        });
        self.alloc_obj(ScriptObject::native(store))
    }

    pub(crate) fn simple_prop_get(&self, id: ObjId) -> Option<Value> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .find::<SimplePropState>()
                .map(|s| s.value.clone()),
            _ => None,
        }
    }

    pub(crate) fn simple_prop_set(&mut self, id: ObjId, value: Value) -> bool {
        match self.arena.get_mut(id).map(|o| &mut o.data) {
            Some(ObjectData::Native(store)) => {
                if let Some(s) = store.find_mut::<SimplePropState>() {
                    s.value = value;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(crate) fn new_property_object(
        &mut self,
        get: Option<AccessorGetter>,
        set: Option<AccessorSetter>,
        this_obj: Option<ObjId>,
    ) -> ObjId {
        let state = PropertyObjectState {
            get,
            set,
            this_obj,
            canonical: None,
        };
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &PROPERTY_OBJ_CLASS,
            state: Box::new(state),
        });
        self.alloc_obj(ScriptObject::native(store))
    }

    pub(crate) fn property_object_state(&self, id: ObjId) -> Option<PropertyObjectState> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store.find::<PropertyObjectState>().copied(),
            _ => None,
        }
    }

    pub(crate) fn is_property_object(&self, id: ObjId) -> bool {
        self.property_object_state(id).is_some()
    }

    pub(crate) fn property_object_this(&self, id: ObjId) -> Option<ObjId> {
        self.property_object_state(id).and_then(|s| s.this_obj)
    }

    /// Clone a property object with a new bound `ObjThis` (reference
    /// `ChangeClosureObjThis` / `incontextof`).
    pub(crate) fn bind_property_this(&mut self, id: ObjId, context: Option<ObjId>) -> Value {
        let Some(st) = self.property_object_state(id) else {
            return Value::Object(id);
        };
        let canonical = st.canonical.or(Some(id));
        let state = PropertyObjectState {
            get: st.get,
            set: st.set,
            this_obj: context,
            canonical,
        };
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &PROPERTY_OBJ_CLASS,
            state: Box::new(state),
        });
        Value::Object(self.alloc_obj(ScriptObject::native(store)))
    }

    /// Invoke a property object's getter with an explicit `this`, ignoring the
    /// `ObjThis` stored on the property object (reference
    /// `ChangeClosureObjThis(Dest)` when a class member is copied into a new
    /// instance).
    pub(crate) fn property_object_get_as(
        &mut self,
        id: ObjId,
        this: ObjId,
    ) -> Result<Value, TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        match st.get {
            Some(g) => self.call_getter(this, Some(g)),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    pub(crate) fn property_object_set_as(
        &mut self,
        id: ObjId,
        this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        match st.set {
            Some(s) => self.call_setter(this, Some(s), val, "property"),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    pub(crate) fn property_object_get(
        &mut self,
        id: ObjId,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        let sel = st.this_obj.unwrap_or(caller_this);
        match st.get {
            Some(g) => self.call_getter(sel, Some(g)),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    pub(crate) fn property_object_set(
        &mut self,
        id: ObjId,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        let sel = st.this_obj.unwrap_or(caller_this);
        match st.set {
            Some(s) => self.call_setter(sel, Some(s), val, "property"),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    /// Raw value of an accessor slot for `&obj.prop` / `TJS_IGNOREPROP` reads.
    /// Instance members carry `ObjThis` bound to the instance; class-object
    /// members stay unbound like the reference member table.
    pub(crate) fn accessor_raw_value(
        &mut self,
        receiver: ObjId,
        get: Option<AccessorGetter>,
        set: Option<AccessorSetter>,
    ) -> Value {
        let this_obj = if self.is_class_object(receiver) {
            None
        } else {
            Some(receiver)
        };
        Value::Object(self.new_property_object(get, set, this_obj))
    }

    /// `GETP`: default property get (`*value`).
    pub(crate) fn default_prop_get_value(
        &mut self,
        value: &Value,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        let selected = legacy::closure_bound_this(self, value).unwrap_or(caller_this);
        match value {
            Value::Object(id) => {
                if let Some(v) = self.simple_prop_get(*id) {
                    return Ok(v);
                }
                if let Some((ctx, pthis)) = legacy::legacy_property_getter_info(self, value) {
                    return legacy::call_legacy_property_get(self, &ctx, pthis.unwrap_or(selected));
                }
                if let Some(st) = self.property_object_state(*id) {
                    let sel = st.this_obj.unwrap_or(selected);
                    return match st.get {
                        Some(g) => self.call_getter(sel, Some(g)),
                        None => Err(TjsThrow::error("access denied")),
                    };
                }
                Err(TjsThrow::error("Not a function or invalid method/property type"))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            Value::String(s) => Ok(Value::string(s.as_ref())),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    /// `SETP`: default property set (`*value = new_value`).
    pub(crate) fn default_prop_set_value(
        &mut self,
        target: &Value,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let selected = legacy::closure_bound_this(self, target).unwrap_or(caller_this);
        match target {
            Value::Object(id) => {
                if self.simple_prop_set(*id, val.clone()) {
                    return Ok(());
                }
                if let Some((ctx, pthis)) = legacy::legacy_property_getter_info(self, target) {
                    return legacy::call_legacy_property_set(
                        self,
                        &ctx,
                        pthis.unwrap_or(selected),
                        val,
                    );
                }
                if let Some(st) = self.property_object_state(*id) {
                    let sel = st.this_obj.unwrap_or(selected);
                    return match st.set {
                        Some(s) => self.call_setter(sel, Some(s), val, "property"),
                        None => Err(TjsThrow::error("access denied")),
                    };
                }
                Err(TjsThrow::error("Not a function or invalid method/property type"))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    pub fn set_prop_value(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
    ) -> Result<(), TjsThrow> {
        match target {
            Value::Object(id) => self.set_on_object(*id, name, val),
            _ => Err(TjsThrow::error(format!(
                "cannot set property '{}' on a non-object",
                name
            ))),
        }
    }

    pub fn get_index(&mut self, receiver: &Value, idx: &Value) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Value::Integer(n) = idx {
                    if let Some(o) = self.arena.get(id) {
                        if let ObjectData::Native(store) = &o.data {
                            if let Some(s) = store.find::<crate::array::ArrayState>() {
                                let len = s.items.len();
                                let i = if *n < 0 { len as i64 + *n } else { *n };
                                if i < 0 || i as usize >= len {
                                    return Ok(Value::Void);
                                }
                                return Ok(s.items[i as usize].clone());
                            }
                        }
                    }
                }
                if let Some(f) = self.find_class_ops(id, |o| o.get_index) {
                    return f(self, id, idx);
                }
                let key = ops::to_string(idx);
                self.get_prop_value(receiver, &key)
            }
            Value::String(s) => {
                if let Some(i) = index_to_usize(idx) {
                    Ok(s.chars()
                        .nth(i)
                        .map(|c| Value::string(c.to_string()))
                        .unwrap_or(Value::Void))
                } else {
                    Ok(Value::Void)
                }
            }
            Value::Octet(b) => {
                let n = match idx {
                    Value::Integer(i) => *i,
                    Value::Real(r) => *r as i64,
                    Value::String(s) => {
                        let t: &str = s;
                        if t.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            octet_atoi(t)
                        } else if t == "length" {
                            return Ok(Value::Integer(b.len() as i64));
                        } else {
                            return Err(TjsThrow::error(format!("member '{}' not found", t)));
                        }
                    }
                    _ => return Err(TjsThrow::error("invalid index")),
                };
                if n < 0 || n as usize >= b.len() {
                    Err(TjsThrow::error("range error"))
                } else {
                    Ok(Value::Integer(b[n as usize] as i64))
                }
            }
            _ => Ok(Value::Void),
        }
    }

    pub fn set_index(&mut self, target: &Value, idx: &Value, val: Value) -> Result<(), TjsThrow> {
        let id = match target {
            Value::Object(id) => *id,
            _ => return Err(TjsThrow::error("cannot set index on a non-object")),
        };
        self.ensure_valid(id)?;
        if let Value::Integer(n) = idx {
            if let Some(o) = self.arena.get_mut(id) {
                if let ObjectData::Native(store) = &mut o.data {
                    if let Some(s) = store.find_mut::<crate::array::ArrayState>() {
                        let len = s.items.len();
                        let i = if *n < 0 { len as i64 + *n } else { *n };
                        if i < 0 {
                            return Err(TjsThrow::error(format!(
                                "Member \"{}\" does not exist",
                                ops::to_string(idx)
                            )));
                        }
                        let i = i as usize;
                        if i >= s.items.len() {
                            s.items.resize(i + 1, Value::Void);
                        }
                        s.items[i] = val;
                        return Ok(());
                    }
                }
            }
        }
        if let Some(f) = self.find_class_ops(id, |o| o.set_index) {
            return f(self, id, idx, val);
        }
        let key = ops::to_string(idx);
        self.set_prop_value(target, &key, val)
    }
}
