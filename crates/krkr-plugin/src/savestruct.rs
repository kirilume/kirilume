//! Rust port of the original internal `saveStruct.dll` plugin
//! (`plugins/saveStruct.cpp`): `Array.save2/saveStruct2/toStructString` and
//! `Dictionary.saveStruct2/toStructString`.

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm,
};

fn string_stream_from_array(vm: &Vm, this: ObjId, only_lf: bool) -> Result<String, TjsThrow> {
    let items: Vec<Value> = vm
        .array_items(this)
        .ok_or_else(|| TjsThrow::error("save2 requires an Array"))?;
    let nl = if only_lf { "\n" } else { "\r\n" };
    let mut out = String::new();
    for v in &items {
        out.push_str(&tjs2::ops::to_string(v));
        out.push_str(nl);
    }
    Ok(out)
}

fn save_text<F>(vm: &mut Vm, args: &[Value], build: F) -> Result<Value, TjsThrow>
where
    F: FnOnce(&mut Vm, bool) -> Result<String, TjsThrow>,
{
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let path = tjs2::ops::to_string(&args[0]);
    let only_lf = args.len() > 2 && tjs2::ops::to_integer(&args[2]) != 0;
    let text = build(vm, only_lf)?;
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let res = h.borrow().storage.write(&path, &bytes);
    res.map_err(TjsThrow::error)?;
    Ok(Value::Void)
}

fn quote_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn get_variant_string(vm: &Vm, v: &Value, out: &mut String) -> Result<(), TjsThrow> {
    match v {
        Value::Void => out.push_str("void"),
        Value::Null => out.push_str("null"),
        Value::String(s) => quote_string(s, out),
        Value::Octet(b) => {
            out.push_str("<% ");
            for byte in b.iter() {
                out.push_str(&format!("{:02x} ", byte));
            }
            out.push_str("%>");
        }
        Value::Integer(i) => {
            out.push_str("int ");
            out.push_str(&i.to_string());
        }
        Value::Real(r) => {
            out.push_str("real ");
            out.push_str(&tjs2::ops::real_to_string(*r));
        }
        Value::Object(id) => {
            if let Some(items) = vm.array_items(*id) {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    get_variant_string(vm, item, out)?;
                }
                out.push(']');
            } else {
                out.push_str("%[");
                let entries: Vec<(String, Value)> = vm
                    .arena
                    .get(*id)
                    .map(|o| {
                        let mut v: Vec<(String, Value)> = o
                            .props
                            .iter()
                            .filter_map(|(k, s)| match s {
                                tjs2::PropSlot::Data(v) => Some((k.clone(), v.clone())),
                                _ => None,
                            })
                            .collect();
                        v.sort_by(|a, b| a.0.cmp(&b.0));
                        v
                    })
                    .unwrap_or_default();
                let nl = "\r\n";
                for (i, (k, val)) in entries.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                        out.push_str(nl);
                    }
                    quote_string(k, out);
                    out.push_str("=>");
                    get_variant_string(vm, val, out)?;
                }
                out.push(']');
            }
        }
    }
    Ok(())
}

fn array_save2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    save_text(vm, args, |vm, only_lf| string_stream_from_array(vm, this, only_lf))
}

fn array_save_struct2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    save_text(vm, args, |vm, _only_lf| {
        let mut out = String::new();
        get_variant_string(vm, &Value::Object(this), &mut out)?;
        Ok(out)
    })
}

fn array_to_struct_string(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut out = String::new();
    get_variant_string(vm, &Value::Object(this), &mut out)?;
    Ok(Value::string(out))
}

fn dict_save_struct2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    save_text(vm, args, |vm, _only_lf| {
        let mut out = String::new();
        get_variant_string(vm, &Value::Object(this), &mut out)?;
        Ok(out)
    })
}

fn dict_to_struct_string(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut out = String::new();
    get_variant_string(vm, &Value::Object(this), &mut out)?;
    Ok(Value::string(out))
}

static ARRAY_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "save2",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(array_save2),
    },
    NativeMemberDef {
        name: "saveStruct2",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(array_save_struct2),
    },
    NativeMemberDef {
        name: "toStructString",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(array_to_struct_string),
    },
];

static DICT_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "saveStruct2",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(dict_save_struct2),
    },
    NativeMemberDef {
        name: "toStructString",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(dict_to_struct_string),
    },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Array", ARRAY_MEMBERS)?;
    ctx.attach_native_members("Dictionary", DICT_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "savestruct.dll",
    register,
    unregister: None,
};
