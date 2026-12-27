//! `addFont.dll` plugin: attaches `System.addFont` (`plugins/addFont.cpp`).
//!
//! Registers every face of a font file from the project storage and returns
//! the number of registered faces (`void` when the file cannot be opened).

use krkr_core::classes::font::ensure_default_fonts_loaded;
use krkr_core::filesystem::storage::StorageManager;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use krkr_core::media::font::load_font_bytes_at;
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn arg_str(args: &[Value], idx: usize) -> String {
    tjs2::ops::to_string(args.get(idx).unwrap_or(&Value::Void))
}

fn sys_add_font(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let storage = arg_str(args, 0);
    let bytes = krkr_core::main::plugin::storage_read_vm(vm, &storage);
    let Some(bytes) = bytes else {
        return Ok(Value::Void);
    };
    let face_count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1).max(1);
    let local_name = StorageManager::get_local_name(&storage);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mut hb = h.borrow_mut();
    ensure_default_fonts_loaded(&mut hb);
    let mut registered: i64 = 0;
    for index in 0..face_count {
        let Some(mut loaded) = load_font_bytes_at(bytes.clone(), index) else {
            continue;
        };
        if let Ok(face) = ttf_parser::Face::parse(&bytes, index) {
            for name in face.names() {
                if name.name_id != 1 && name.name_id != 16 {
                    continue;
                }
                if let Some(s) = name.to_string() {
                    let s = s.trim().trim_matches('\0').to_string();
                    if !s.is_empty() && !loaded.names.iter().any(|n| n.eq_ignore_ascii_case(&s)) {
                        loaded.names.push(s);
                    }
                }
            }
        }
        for extra in [storage.as_str(), local_name.as_str()] {
            if !extra.is_empty() && !loaded.names.iter().any(|n| n.eq_ignore_ascii_case(extra)) {
                loaded.names.push(extra.to_string());
            }
        }
        if !hb.fonts.iter().any(|f| f.face.eq_ignore_ascii_case(&loaded.face)) {
            if hb.default_face.is_none() {
                hb.default_face = Some(loaded.face.clone());
            }
            hb.fonts.push(loaded);
            hb.font_faces_missing.clear();
        }
        registered += 1;
    }
    Ok(Value::Integer(registered))
}

static SYSTEM_MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "addFont",
    flags: MemberFlags::STATIC,
    kind: NativeMemberKind::Method(sys_add_font),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("System", SYSTEM_MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "addFont.dll",
    register,
    unregister: None,
};
