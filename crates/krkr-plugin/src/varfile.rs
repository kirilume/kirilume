//! `varfile.dll` plugin: registers the `var://` storage media that maps
//! storage names to TJS global object members, ported from
//! `plugins/varfile.cpp`.
//!
//! Normalized names look like `var://./path/to/value`; the path is resolved
//! against the global object and array elements are addressable by index.
//! Only octet values are treated as files.

use std::sync::Arc;

use krkr_core::main::plugin::StorageMedia;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{ObjId, TjsThrow, Value, Vm};

fn is_directory(vm: &Vm, v: &Value) -> bool {
    match v {
        Value::Object(id) => vm.arena.get(*id).map(|o| !o.invalidated).unwrap_or(false),
        _ => false,
    }
}

fn is_file(v: &Value) -> bool {
    matches!(v, Value::Octet(_))
}

/// TJSStringToInteger: parse a leading integer (allows whitespace/sign).
fn string_to_integer(s: &str) -> i64 {
    let t = s.trim_start();
    let mut chars = t.chars().peekable();
    let mut sign = 1i64;
    if let Some(&c) = chars.peek() {
        if c == '-' {
            sign = -1;
            chars.next();
        } else if c == '+' {
            chars.next();
        }
    }
    let mut val: i64 = 0;
    let mut any = false;
    while let Some(&c) = chars.peek() {
        if let Some(d) = c.to_digit(10) {
            val = val.saturating_mul(10).saturating_add(d as i64);
            any = true;
            chars.next();
        } else {
            break;
        }
    }
    let _ = any;
    sign * val
}

fn get_member(vm: &mut Vm, base: ObjId, member: &str) -> Option<Value> {
    let base_val = Value::Object(base);
    if vm.is_instance_of_named(&base_val, "Array") {
        let idx = string_to_integer(member);
        if let Ok(v) = vm.get_index(&base_val, &Value::Integer(idx)) {
            if !v.is_void() {
                return Some(v);
            }
        }
    }
    if vm.has_member(base, member).unwrap_or(false) {
        vm.get_prop_value(&base_val, member).ok()
    } else {
        None
    }
}

/// Split the media name (`./domain/path` style from the media manager) into
/// the parent object and the trailing file/folder name.
fn get_parent_name(vm: &mut Vm, name: &str) -> Result<(Value, String), TjsThrow> {
    let Some(slash) = name.find('/') else {
        return Err(TjsThrow::error(format!("invalid path:{}", name)));
    };
    let dname = &name[..slash];
    if dname != "." {
        return Err(TjsThrow::error(format!("no such domain:{}", dname)));
    }
    let mut path = name[slash + 1..].to_string();
    let mut base = Value::Object(vm.globals);
    while !path.is_empty() {
        let Some(pos) = path.find('/') else {
            break;
        };
        if pos == 0 {
            base = Value::Void;
            break;
        }
        let member = path[..pos].to_string();
        let next = path[pos + 1..].to_string();
        let Some(base_id) = base.as_object() else {
            base = Value::Void;
            break;
        };
        if !is_directory(vm, &base) {
            base = Value::Void;
            break;
        }
        match get_member(vm, base_id, &member) {
            Some(v) if is_directory(vm, &v) => {
                base = v;
                path = next;
            }
            _ => {
                base = Value::Void;
                break;
            }
        }
    }
    Ok((base, path))
}

fn get_file(vm: &mut Vm, name: &str) -> Option<Value> {
    let (base, fname) = get_parent_name(vm, name).ok()?;
    if !is_directory(vm, &base) || fname.is_empty() {
        return None;
    }
    let base_id = base.as_object()?;
    let value = get_member(vm, base_id, &fname)?;
    if is_file(&value) {
        Some(value)
    } else {
        None
    }
}

struct VarMedia;

impl StorageMedia for VarMedia {
    fn name(&self) -> &'static str {
        "var"
    }

    fn exists(&self, vm: &mut Vm, path: &str) -> bool {
        get_file(vm, path).is_some()
    }

    fn read(&self, vm: &mut Vm, path: &str) -> Option<Vec<u8>> {
        match get_file(vm, path)? {
            Value::Octet(bytes) => Some(bytes.to_vec()),
            _ => None,
        }
    }

    fn write(&self, vm: &mut Vm, path: &str, data: &[u8]) -> Result<(), TjsThrow> {
        let (base, fname) = match get_parent_name(vm, path) {
            Ok(v) => v,
            Err(_) => {
                return Err(TjsThrow::error(format!("cannot open memfile:{}", path)));
            }
        };
        if !is_directory(vm, &base) || fname.is_empty() {
            return Err(TjsThrow::error(format!("cannot open memfile:{}", path)));
        }
        let Some(base_id) = base.as_object() else {
            return Err(TjsThrow::error(format!("cannot open memfile:{}", path)));
        };
        let octet: std::rc::Rc<[u8]> = std::rc::Rc::from(data);
        vm.set_prop_value(&Value::Object(base_id), &fname, Value::Octet(octet))
            .map_err(|_| TjsThrow::error(format!("cannot open memfile:{}", path)))?;
        Ok(())
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_storage_media(Arc::new(VarMedia))?;
    ctx.register_global("varfileLoaded", Value::bool(true))?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "varfile.dll",
    register,
    unregister: None,
};
