//! Native `Dictionary` class, mirroring the original TJS2 `tjsDictionary.cpp`.
//!
//! A dictionary instance is a normal native-class instance; its members live
//! in the object's ordinary property table (`ScriptObject::props`), so
//! property get/set/delete and `[]` indexing work through the standard member
//! resolution path. The native state is only a marker identifying the class.


use crate::array::ArrayState;
use crate::native::{NativeComponent, NativeStore};
use crate::native_class;
use crate::object::{ObjectData, PropSlot, ScriptObject, PropMap};
use crate::{ops, ObjId, TjsThrow, Value, Vm};

#[derive(Default)]
pub(crate) struct DictionaryState;

impl crate::NativeState for DictionaryState {}

/// Build a fresh `Dictionary` native instance (used by `%[...]` literals).
pub(crate) fn new_dictionary_object(vm: &mut Vm) -> ObjId {
    let class_id = vm.native_classes.get("Dictionary").copied();
    let mut store = NativeStore::new();
    store.components.push(NativeComponent {
        class: &DICTIONARY_CLASS,
        state: Box::new(DictionaryState),
    });
    vm.alloc_obj(ScriptObject {
        meta: class_id,
        props: PropMap::default(),
        data: ObjectData::Native(store),
        class_names: Vec::new(),
        invalidated: false,
        invalidating: false,
        bound: None,
    })
}

fn dictionary_construct(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() > 1 {
        return Err(TjsThrow::error(
            "Dictionary constructor takes at most one argument",
        ));
    }
    Ok(Value::Void)
}

fn dictionary_assign(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("assign requires an object"));
    }
    let clear = match args.get(1) {
        None | Some(Value::Void) => true,
        Some(v) => ops::truthy(v),
    };
    let Value::Object(sid) = &args[0] else {
        return Err(TjsThrow::error("assign requires an object"));
    };
    let sid = *sid;
    if sid == this {
        return Ok(Value::Void);
    }
    // Gather source members before touching the destination (self-assignment
    // and Array sources are handled uniformly).
    let source_entries: Vec<(String, Value)> = if let Ok(st) = vm.native_state::<ArrayState>(sid) {
        let items = st.items.clone();
        let mut out = Vec::new();
        let mut i = 0;
        while i + 1 < items.len() {
            out.push((ops::to_string(&items[i]), items[i + 1].clone()));
            i += 2;
        }
        out
    } else if let Some(o) = vm.arena.get(sid) {
        o.props
            .iter()
            .filter_map(|(k, slot)| match slot {
                PropSlot::Data(v) => Some((k.clone(), v.clone())),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    if let Some(o) = vm.arena.get_mut(this) {
        if clear {
            o.props.clear();
        }
        for (k, v) in source_entries {
            o.props.insert(k, PropSlot::Data(v));
        }
    }
    Ok(Value::Void)
}

pub(crate) fn is_dictionary_object(vm: &Vm, id: ObjId) -> bool {
    vm.native_state::<DictionaryState>(id).is_ok()
}

/// Deep structural clone used by Dictionary/Array.assignStruct (original
/// tAssignStructCallback): nested dictionaries and arrays are cloned,
/// cycles become null, other object types are shared.
pub(crate) fn clone_struct_value(
    vm: &mut Vm,
    val: &Value,
    stack: &mut Vec<ObjId>,
) -> Result<Value, TjsThrow> {
    let Value::Object(id) = val else {
        return Ok(val.clone());
    };
    let id = *id;
    if vm.native_state::<crate::array::ArrayState>(id).is_ok() {
        if stack.contains(&id) {
            return Ok(Value::Null);
        }
        stack.push(id);
        let items = vm.native_state::<crate::array::ArrayState>(id)?.items.clone();
        let mut out = Vec::with_capacity(items.len());
        for it in &items {
            out.push(clone_struct_value(vm, it, stack)?);
        }
        stack.pop();
        let new_id = crate::array::new_array_object(vm, out);
        return Ok(Value::Object(new_id));
    }
    if vm.native_state::<DictionaryState>(id).is_ok() {
        if stack.contains(&id) {
            return Ok(Value::Null);
        }
        stack.push(id);
        let entries: Vec<(String, Value)> = vm
            .arena
            .get(id)
            .map(|o| {
                o.props
                    .iter()
                    .filter_map(|(k, slot)| match slot {
                        PropSlot::Data(v) => Some((k.clone(), v.clone())),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut cloned = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            cloned.push((k, clone_struct_value(vm, &v, stack)?));
        }
        stack.pop();
        let new_id = new_dictionary_object(vm);
        if let Some(o) = vm.arena.get_mut(new_id) {
            for (k, v) in cloned {
                o.props.insert(k, PropSlot::Data(v));
            }
        }
        return Ok(Value::Object(new_id));
    }
    Ok(val.clone())
}

/// Structural assign into dst (Dictionary or Array) from src.
pub fn assign_struct(vm: &mut Vm, dst: ObjId, src: &Value) -> Result<(), TjsThrow> {
    let Value::Object(sid) = src else {
        return Err(TjsThrow::error("assignStruct requires an object"));
    };
    let sid = *sid;
    if vm.native_state::<crate::array::ArrayState>(dst).is_ok()
        && vm.native_state::<crate::array::ArrayState>(sid).is_ok()
    {
        let items = vm.native_state::<crate::array::ArrayState>(sid)?.items.clone();
        let mut stack = vec![sid];
        let mut out = Vec::with_capacity(items.len());
        for it in &items {
            out.push(clone_struct_value(vm, it, &mut stack)?);
        }
        vm.native_state_mut::<crate::array::ArrayState>(dst)?.items = out;
        return Ok(());
    }
    if vm.native_state::<DictionaryState>(sid).is_ok() {
        let entries: Vec<(String, Value)> = vm
            .arena
            .get(sid)
            .map(|o| {
                o.props
                    .iter()
                    .filter_map(|(k, slot)| match slot {
                        PropSlot::Data(v) => Some((k.clone(), v.clone())),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut stack = vec![sid];
        let mut cloned = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            cloned.push((k, clone_struct_value(vm, &v, &mut stack)?));
        }
        if let Some(o) = vm.arena.get_mut(dst) {
            o.props.clear();
            for (k, v) in cloned {
                o.props.insert(k, PropSlot::Data(v));
            }
        }
        return Ok(());
    }
    Err(TjsThrow::error("assignStruct requires dictionary or array"))
}

fn dictionary_assign_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("assignStruct requires an object"));
    }
    assign_struct(vm, this, &args[0])?;
    Ok(Value::Void)
}

fn dictionary_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(o) = vm.arena.get_mut(this) {
        o.props.clear();
    }
    Ok(Value::Void)
}

fn dictionary_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Structured storage (saveStruct / loadStruct)
// ---------------------------------------------------------------------------

fn serialize_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn serialize_dict(
    vm: &Vm,
    entries: &[(String, Value)],
    indent: usize,
    out: &mut String,
    depth: usize,
) {
    out.push_str("(const) %[\n");
    let pad = " ".repeat(indent + 1);
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        out.push_str(&pad);
        serialize_string(k, out);
        out.push_str(" => ");
        serialize_struct_value(vm, v, indent + 1, out, depth + 1);
    }
    if !entries.is_empty() {
        out.push('\n');
    }
    out.push_str(&" ".repeat(indent));
    out.push(']');
}

pub(crate) fn serialize_array(vm: &Vm, items: &[Value], indent: usize, out: &mut String, depth: usize) {
    out.push_str("(const) [\n");
    let pad = " ".repeat(indent + 1);
    for (i, it) in items.iter().enumerate() {
        out.push_str(&pad);
        serialize_struct_value(vm, it, indent + 1, out, depth + 1);
        if i + 1 < items.len() {
            out.push_str(",\n");
        } else {
            out.push('\n');
        }
    }
    out.push_str(&" ".repeat(indent));
    out.push(']');
}

fn serialize_struct_value(vm: &Vm, v: &Value, indent: usize, out: &mut String, depth: usize) {
    if depth > 64 {
        out.push_str("null /* object recursion detected */");
        return;
    }
    match v {
        Value::Void => out.push_str("void"),
        Value::Null => out.push_str("null"),
        Value::Integer(i) => out.push_str(&i.to_string()),
        Value::Real(r) => {
            if !r.is_finite() {
                out.push_str("0.0");
            } else {
                let s = format!("{}", r);
                out.push_str(&s);
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    out.push_str(".0");
                }
            }
        }
        Value::String(s) => serialize_string(s, out),
        Value::Octet(_) => out.push_str("void"),
        Value::Object(id) => {
            if let Ok(arr) = vm.native_state::<ArrayState>(*id) {
                let items = arr.items.clone();
                serialize_array(vm, &items, indent, out, depth + 1);
                return;
            }
            let Some(o) = vm.arena.get(*id) else {
                out.push_str("null");
                return;
            };
            if matches!(
                o.data,
                ObjectData::Closure(_) | ObjectData::Class(_) | ObjectData::NativeFunction { .. }
            ) || o.data.is_class()
            {
                out.push_str("null");
                return;
            }
            let mut entries: Vec<(String, Value)> = o
                .props
                .iter()
                .filter_map(|(k, slot)| match slot {
                    PropSlot::Data(v) => Some((k.clone(), v.clone())),
                    _ => None,
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            serialize_dict(vm, &entries, indent, out, depth + 1);
        }
    }
}

trait ObjectDataExt {
    fn is_class(&self) -> bool;
}
impl ObjectDataExt for ObjectData {
    fn is_class(&self) -> bool {
        matches!(self, ObjectData::Class(_))
    }
}

fn dictionary_save_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(ops::to_string)
        .ok_or_else(|| TjsThrow::error("saveStruct requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => ops::to_string(v),
    };
    if mode.contains('b') {
        let data = crate::binserde::save_binary(vm, this);
        vm.io_write_bin(&name, &data, &mode)
            .map_err(TjsThrow::error)?;
        return Ok(Value::Object(this));
    }
    let mut out = String::new();
    // Serialize `this` as a dictionary/array regardless of its runtime class.
    if let Ok(arr) = vm.native_state::<ArrayState>(this) {
        let items = arr.items.clone();
        serialize_array(vm, &items, 0, &mut out, 0);
    } else {
        let mut entries: Vec<(String, Value)> = match vm.arena.get(this) {
            Some(o) => o
                .props
                .iter()
                .filter_map(|(k, slot)| match slot {
                    PropSlot::Data(v) => Some((k.clone(), v.clone())),
                    _ => None,
                })
                .collect(),
            None => Vec::new(),
        };
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        serialize_dict(vm, &entries, 0, &mut out, 0);
    }
    vm.io_write_text(&name, &out, &mode)
        .map_err(TjsThrow::error)?;
    Ok(Value::Object(this))
}

fn dictionary_load_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(ops::to_string)
        .ok_or_else(|| TjsThrow::error("loadStruct requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => ops::to_string(v),
    };
    let is_dict = vm.native_state::<DictionaryState>(this).is_ok();
    if is_dict {
        if let Some(o) = vm.arena.get_mut(this) {
            o.props.clear();
        }
    }
    let data = vm
        .io_read_bin(&name, &mode)
        .ok_or_else(|| TjsThrow::error(format!("Cannot open storage {}", name)))?;
    let target = if is_dict {
        crate::binserde::LoadTarget::Dict(this)
    } else {
        crate::binserde::LoadTarget::None
    };
    crate::binserde::load_binary(vm, &data, target)
}

native_class! {
    class Dictionary: DICTIONARY_CLASS {
        name: "Dictionary";
        state: DictionaryState;
        construct: dictionary_construct;
        members: {
            (static method "assign" => dictionary_assign),
            (static method "assignStruct" => dictionary_assign_struct),
            (static method "clear" => dictionary_clear),
            (static method "load" => dictionary_noop),
            (static method "save" => dictionary_noop),
            (static method "loadStruct" => dictionary_load_struct),
            (static method "saveStruct" => dictionary_save_struct),
        }
    }
}
