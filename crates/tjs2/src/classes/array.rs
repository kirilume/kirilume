//! Native `Array` class, mirroring the original TJS2 `tjsArray.cpp`.
//!
//! Array instances are ordinary native-class instances: their items live in
//! [`ArrayState`] inside the standard `NativeStore`, numeric indexing goes
//! through the class [`ClassOps`] hooks, and the methods/properties below are
//! regular `native_class!` members.

use std::cmp::Ordering;

use crate::native::{ClassOps, NativeComponent, NativeState, NativeStore};
use crate::native_class;
use crate::object::{ObjectData, PropMap, ScriptObject};
use crate::{ops, ObjId, TjsThrow, Value, Vm};

#[derive(Default)]
pub(crate) struct ArrayState {
    pub items: Vec<Value>,
}

/// Port of `tjsArray.cpp`'s `IsNumber` + `TJS_atoi`: accepts optional
/// surrounding ASCII whitespace, an optional sign and digits with optional
/// '.' characters (TJS_atoi stops at the first '.').  Negative results index
/// from the end of the array.
fn parse_index_name(s: &str) -> Option<i64> {
    let is_space = |c: char| {
        let v = c as u32;
        v == 32 || v == 9 || v == 10 || v == 13 || v == 12 || v == 11
    };
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() && is_space(chars[i]) {
        i += 1;
    }
    if i >= chars.len() {
        return None;
    }
    let mut org = i;
    if chars[i] == '-' {
        i += 1;
    } else if chars[i] == '+' {
        i += 1;
        org = i;
    }
    if i >= chars.len() {
        return None;
    }
    while i < chars.len() && is_space(chars[i]) {
        i += 1;
    }
    if i >= chars.len() || !chars[i].is_ascii_digit() {
        return None;
    }
    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
        i += 1;
    }
    while i < chars.len() && is_space(chars[i]) {
        i += 1;
    }
    if i != chars.len() {
        return None;
    }
    let mut j = org;
    while j < chars.len() && (chars[j] as u32) <= 0x20 {
        j += 1;
    }
    if j >= chars.len() {
        return Some(0);
    }
    let mut neg = false;
    if chars[j] == '-' {
        neg = true;
        j += 1;
        while j < chars.len() && (chars[j] as u32) <= 0x20 {
            j += 1;
        }
        if j >= chars.len() {
            return Some(0);
        }
    }
    let mut r: i32 = 0;
    while j < chars.len() && chars[j].is_ascii_digit() {
        r = r.wrapping_mul(10).wrapping_add(chars[j] as i32 - '0' as i32);
        j += 1;
    }
    if neg {
        r = r.wrapping_neg();
    }
    Some(r as i64)
}

fn index_key(idx: &Value) -> Option<i64> {
    match idx {
        Value::Integer(i) => Some(*i),
        Value::Real(r) => parse_index_name(&ops::real_to_string(*r)),
        Value::String(s) => parse_index_name(s),
        _ => None,
    }
}

fn normalize_index(i: i64, len: usize) -> i64 {
    if i < 0 {
        len as i64 + i
    } else {
        i
    }
}

/// Build a fresh `Array` native instance (used by array literals and by
/// methods that return arrays).
pub(crate) fn new_array_object(vm: &mut Vm, items: Vec<Value>) -> ObjId {
    let class_id = vm.native_classes.get("Array").copied();
    let mut store = NativeStore::new();
    store.components.push(NativeComponent {
        class: &ARRAY_CLASS,
        state: Box::new(ArrayState { items }),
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

impl NativeState for ArrayState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        for v in &self.items {
            if let Value::Object(id) = v {
                out.push(*id);
            }
        }
    }
}

fn array_construct(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {    if !args.is_empty() {
        return Err(TjsThrow::error("Array constructor takes no arguments"));
    }
    Ok(Value::Void)
}

fn array_get_count(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<ArrayState>(this)?.items.len() as i64,
    ))
}

fn array_set_count(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let n = ops::to_integer(&val).max(0) as usize;
    vm.native_state_mut::<ArrayState>(this)?
        .items
        .resize(n, Value::Void);
    Ok(())
}

pub(crate) fn array_get_index(vm: &mut Vm, this: ObjId, idx: &Value) -> Result<Value, TjsThrow> {
    if let Some(i) = index_key(idx) {
        let st = vm.native_state::<ArrayState>(this)?;
        let n = normalize_index(i, st.items.len());
        if n < 0 || n as usize >= st.items.len() {
            return Ok(Value::Void);
        }
        return Ok(st.items[n as usize].clone());
    }
    let key = ops::to_string(idx);
    if key == "length" || key == "count" {
        return array_get_count(vm, this);
    }
    vm.get_prop_value(&Value::Object(this), &key)
}

pub(crate) fn array_set_index(vm: &mut Vm, this: ObjId, idx: &Value, val: Value) -> Result<(), TjsThrow> {
    if let Some(i) = index_key(idx) {
        let st = vm.native_state_mut::<ArrayState>(this)?;
        let n = normalize_index(i, st.items.len());
        if n < 0 {
            return Err(TjsThrow::error(format!(
                "Member \"{}\" does not exist",
                ops::to_string(idx)
            )));
        }
        let n = n as usize;
        if n >= st.items.len() {
            st.items.resize(n + 1, Value::Void);
        }
        st.items[n] = val;
        return Ok(());
    }
    let key = ops::to_string(idx);
    if key == "length" || key == "count" {
        return array_set_count(vm, this, val);
    }
    vm.set_prop_value(&Value::Object(this), &key, val)
}

fn array_delete_index(vm: &mut Vm, this: ObjId, idx: &Value) -> Result<bool, TjsThrow> {
    if let Some(i) = index_key(idx) {
        let st = vm.native_state_mut::<ArrayState>(this)?;
        let n = normalize_index(i, st.items.len());
        if n < 0 || n as usize >= st.items.len() {
            return Ok(false);
        }
        st.items.remove(n as usize);
        return Ok(true);
    }
    let key = ops::to_string(idx);
    if key == "length" || key == "count" {
        return Ok(false);
    }
    if let Some(o) = vm.arena.get_mut(this) {
        return Ok(o.props.remove(&key).is_some());
    }
    Ok(false)
}

fn array_pack(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("pack requires a template string"));
    }
    let Value::String(template) = &args[0] else {
        return Err(TjsThrow::error("pack template must be a string"));
    };
    let items = vm.native_state::<ArrayState>(this)?.items.clone();
    crate::octpack::array_pack(template, &items)
}

fn array_split(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("split requires a pattern and a string"));
    }
    let target = ops::to_string(&args[1]);
    let purgeempty = args.len() >= 4 && !matches!(args[3], Value::Void) && ops::truthy(&args[3]);
    // RegExp pattern: delegate to RegExp.split.
    if let Value::Object(rid) = &args[0] {
        if crate::regexp::is_regexp(vm, *rid) {
            let result = vm.call_method(
                Value::Object(*rid),
                "split",
                vec![
                    Value::string(target),
                    Value::Void,
                    Value::bool(purgeempty),
                ],
            )?;
            let items = match result {
                Value::Object(aid) => vm.native_state::<ArrayState>(aid)?.items.clone(),
                _ => Vec::new(),
            };
            vm.native_state_mut::<ArrayState>(this)?.items = items;
            return Ok(Value::Object(this));
        }
    }
    let delimiters = ops::to_string(&args[0]);
    let mut out: Vec<Value> = Vec::new();
    let mut cur = String::new();
    for ch in target.chars() {
        if delimiters.contains(ch) {
            if !purgeempty || !cur.is_empty() {
                out.push(Value::string(std::mem::take(&mut cur)));
            }
        } else {
            cur.push(ch);
        }
    }
    if !purgeempty || !cur.is_empty() {
        out.push(Value::string(cur));
    }
    vm.native_state_mut::<ArrayState>(this)?.items = out;
    Ok(Value::Object(this))
}

fn array_join(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("join requires a delimiter"));
    }
    let delimiter = ops::to_string(&args[0]);
    let purgeempty = args.len() >= 3 && !matches!(args[2], Value::Void) && ops::truthy(&args[2]);
    let st = vm.native_state::<ArrayState>(this)?;
    let mut out = String::new();
    let mut first = true;
    for v in &st.items {
        if purgeempty && matches!(v, Value::Void) {
            continue;
        }
        if !first {
            out.push_str(&delimiter);
        }
        first = false;
        out.push_str(&ops::to_string(v));
    }
    Ok(Value::string(out))
}

fn number_cmp(a: &Value, b: &Value) -> Ordering {
    ops::to_real(a)
        .partial_cmp(&ops::to_real(b))
        .unwrap_or(Ordering::Equal)
}

fn string_cmp(a: &Value, b: &Value) -> Ordering {
    ops::to_string(a).cmp(&ops::to_string(b))
}

fn normal_cmp(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Integer(x), Value::Integer(y)) => x.cmp(y),
        (Value::Real(x), Value::Real(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::String(_), Value::String(_)) => number_cmp(a, b),
        _ => number_cmp(a, b),
    }
}

fn array_sort(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut items = vm.native_state::<ArrayState>(this)?.items.clone();
    let first = args.first().filter(|v| !matches!(v, Value::Void));
    match first {
        Some(Value::Object(_)) => {
            let cmp_fn = first.unwrap().clone();
            let mut error: Option<TjsThrow> = None;
            items.sort_by(|a, b| {
                if error.is_some() {
                    return Ordering::Equal;
                }
                match vm.call_value(cmp_fn.clone(), None, vec![a.clone(), b.clone()]) {
                    Ok(v) => {
                        if ops::truthy(&v) {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        }
                    }
                    Err(e) => {
                        error = Some(e);
                        Ordering::Equal
                    }
                }
            });
            if let Some(e) = error {
                return Err(e);
            }
        }
        _ => {
            let mode = first.map(ops::to_string).unwrap_or_else(|| "+".to_string());
            let method = mode.chars().next().unwrap_or('+');
            match method {
                '+' => items.sort_by(normal_cmp),
                '-' => items.sort_by(|a, b| normal_cmp(b, a)),
                '0' => items.sort_by(number_cmp),
                '9' => items.sort_by(|a, b| number_cmp(b, a)),
                'a' => items.sort_by(string_cmp),
                'z' => items.sort_by(|a, b| string_cmp(b, a)),
                _ => items.sort_by(normal_cmp),
            }
        }
    }
    vm.native_state_mut::<ArrayState>(this)?.items = items;
    Ok(Value::Void)
}

fn array_reverse(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<ArrayState>(this)?.items.reverse();
    Ok(Value::Void)
}

fn array_assign(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("assign requires an object"));
    }
    let src_items = match &args[0] {
        Value::Object(sid) => {
            if let Ok(st) = vm.native_state::<ArrayState>(*sid) {
                Some(st.items.clone())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(items) = src_items {
        vm.native_state_mut::<ArrayState>(this)?.items = items;
        return Ok(Value::Void);
    }
    // Copy from a dictionary/plain object as alternating key/value pairs
    // (original tTJSArrayNI::Assign uses EnumMembers).
    let Value::Object(sid) = &args[0] else {
        let _ = vm.native_state_mut::<ArrayState>(this)?.items.clear();
        return Ok(Value::Void);
    };
    let mut entries: Vec<(String, Value)> = Vec::new();
    if let Some(o) = vm.arena.get(*sid) {
        for (k, slot) in &o.props {
            if let crate::object::PropSlot::Data(v) = slot {
                entries.push((k.clone(), v.clone()));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut items = Vec::with_capacity(entries.len() * 2);
    for (k, v) in entries {
        items.push(Value::string(k));
        items.push(v);
    }
    vm.native_state_mut::<ArrayState>(this)?.items = items;
    Ok(Value::Void)
}

fn array_assign_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("assignStruct requires an object"));
    }
    crate::dictionary::assign_struct(vm, this, &args[0])?;
    Ok(Value::Void)
}

fn array_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<ArrayState>(this)?.items.clear();
    Ok(Value::Void)
}

fn array_erase(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("erase requires an index"));
    }
    let idx = ops::to_integer(&args[0]);
    let st = vm.native_state_mut::<ArrayState>(this)?;
    if idx >= 0 && (idx as usize) < st.items.len() {
        st.items.remove(idx as usize);
    }
    Ok(Value::Void)
}

fn array_remove(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("remove requires a value"));
    }
    let needle = &args[0];
    let erase_all = args.get(1).map(|v| !matches!(v, Value::Void) && ops::truthy(v)).unwrap_or(true);
    let st = vm.native_state_mut::<ArrayState>(this)?;
    let before = st.items.len();
    if erase_all {
        st.items.retain(|v| !ops::strict_eq(v, needle));
    } else if let Some(pos) = st.items.iter().position(|v| ops::strict_eq(v, needle)) {
        st.items.remove(pos);
    }
    Ok(Value::Integer((before - st.items.len()) as i64))
}

fn array_insert(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("insert requires an index and a value"));
    }
    let pos = ops::to_integer(&args[0]).max(0) as usize;
    let st = vm.native_state_mut::<ArrayState>(this)?;
    let pos = pos.min(st.items.len());
    st.items.insert(pos, args[1].clone());
    Ok(Value::Void)
}

fn array_add(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("add requires a value"));
    }
    let st = vm.native_state_mut::<ArrayState>(this)?;
    st.items.push(args[0].clone());
    Ok(Value::Integer((st.items.len() - 1) as i64))
}

fn array_push(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<ArrayState>(this)?;
    st.items.extend_from_slice(args);
    Ok(Value::Integer(st.items.len() as i64))
}

fn array_pop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(vm
        .native_state_mut::<ArrayState>(this)?
        .items
        .pop()
        .unwrap_or(Value::Void))
}

fn array_shift(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<ArrayState>(this)?;
    if st.items.is_empty() {
        Ok(Value::Void)
    } else {
        Ok(st.items.remove(0))
    }
}

fn array_unshift(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<ArrayState>(this)?;
    let mut new_items = args.to_vec();
    new_items.append(&mut st.items);
    st.items = new_items;
    Ok(Value::Integer(st.items.len() as i64))
}

fn array_find(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("find requires a value"));
    }
    let needle = &args[0];
    let st = vm.native_state::<ArrayState>(this)?;
    let len = st.items.len() as i64;
    let mut start = args.get(1).map(ops::to_integer).unwrap_or(0);
    if start < 0 {
        start += len;
    }
    if start < 0 {
        start = 0;
    }
    if start >= len {
        return Ok(Value::Integer(-1));
    }
    for (i, v) in st.items.iter().enumerate().skip(start as usize) {
        if ops::strict_eq(v, needle) {
            return Ok(Value::Integer(i as i64));
        }
    }
    Ok(Value::Integer(-1))
}

fn array_index_of(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    array_find(vm, this, args)
}

fn array_slice(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let items = vm.native_state::<ArrayState>(this)?.items.clone();
    let len = items.len() as i64;
    let mut start = args.first().map(ops::to_integer).unwrap_or(0);
    let mut end = args.get(1).map(ops::to_integer).unwrap_or(len);
    if start < 0 {
        start += len;
    }
    if end < 0 {
        end += len;
    }
    let s = start.clamp(0, len) as usize;
    let e = end.clamp(0, len) as usize;
    let sub: Vec<Value> = if s < e {
        items[s..e].to_vec()
    } else {
        Vec::new()
    };
    let id = new_array_object(vm, sub);
    Ok(Value::Object(id))
}

fn array_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(crate::ops::to_string)
        .ok_or_else(|| TjsThrow::error("load requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => crate::ops::to_string(v),
    };
    let text = vm
        .io_read_text(&name, &mode)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    let mut lines: Vec<Value> = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' || c == '\n' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            lines.push(Value::string(std::mem::take(&mut cur)));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        lines.push(Value::string(cur));
    }
    vm.native_state_mut::<ArrayState>(this)?.items = lines;
    Ok(Value::Object(this))
}

fn array_save(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(crate::ops::to_string)
        .ok_or_else(|| TjsThrow::error("save requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => crate::ops::to_string(v),
    };
    let items = vm.native_state::<ArrayState>(this)?.items.clone();
    let mut out = String::new();
    for it in &items {
        match it {
            Value::String(s) => out.push_str(s),
            Value::Integer(i) => out.push_str(&i.to_string()),
            Value::Real(r) => out.push_str(&crate::ops::to_string(&Value::Real(*r))),
            _ => {}
        }
        out.push('\n');
    }
    vm.io_write_text(&name, &out, &mode)
        .map_err(TjsThrow::error)?;
    Ok(Value::Object(this))
}

fn array_load_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(crate::ops::to_string)
        .ok_or_else(|| TjsThrow::error("loadStruct requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => crate::ops::to_string(v),
    };
    vm.native_state_mut::<ArrayState>(this)?.items.clear();
    let data = vm
        .io_read_bin(&name, &mode)
        .ok_or_else(|| TjsThrow::error(format!("Cannot open storage {}", name)))?;
    crate::binserde::load_binary(vm, &data, crate::binserde::LoadTarget::Array(this))
}

fn array_save_struct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = args
        .first()
        .map(crate::ops::to_string)
        .ok_or_else(|| TjsThrow::error("saveStruct requires a storage name"))?;
    let mode = match args.get(1) {
        None | Some(Value::Void) => String::new(),
        Some(v) => crate::ops::to_string(v),
    };
    if mode.contains('b') {
        let data = crate::binserde::save_binary(vm, this);
        vm.io_write_bin(&name, &data, &mode)
            .map_err(TjsThrow::error)?;
        return Ok(Value::Object(this));
    }
    let items = vm.native_state::<ArrayState>(this)?.items.clone();
    let mut out = String::new();
    crate::dictionary::serialize_array(vm, &items, 0, &mut out, 0);
    vm.io_write_text(&name, &out, &mode)
        .map_err(TjsThrow::error)?;
    Ok(Value::Object(this))
}

pub(crate) static ARRAY_OPS: ClassOps = ClassOps {
    get_member: None,
    get_index: Some(array_get_index),
    set_index: Some(array_set_index),
    delete_index: Some(array_delete_index),
    call: None,
};

native_class! {
    class Array: ARRAY_CLASS {
        name: "Array";
        state: ArrayState;
        construct: array_construct;
        ops: &ARRAY_OPS;
        members: {
            (method "split" => array_split),
            (method "join" => array_join),
            (method "sort" => array_sort),
            (method "reverse" => array_reverse),
            (method "assign" => array_assign),
            (method "assignStruct" => array_assign_struct),
            (method "clear" => array_clear),
            (method "erase" => array_erase),
            (method "remove" => array_remove),
            (method "insert" => array_insert),
            (method "add" => array_add),
            (method "push" => array_push),
            (method "pop" => array_pop),
            (method "shift" => array_shift),
            (method "unshift" => array_unshift),
            (method "find" => array_find),
            (method "indexOf" => array_index_of),
            (method "pack" => array_pack),
            (method "slice" => array_slice),
            (method "load" => array_load),
            (method "loadStruct" => array_load_struct),
            (method "save" => array_save),
            (method "saveStruct" => array_save_struct),
            (getter "count" => array_get_count),
            (setter "count" => array_set_count),
            (getter "length" => array_get_count),
            (setter "length" => array_set_count),
        }
    }
}
