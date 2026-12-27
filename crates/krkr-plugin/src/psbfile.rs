//! Rust port of the original internal `psbfile.dll` plugin
//! (`engine/krkr/src/plugins/psbfile`).
//!
//! Registers the `PSBFile` native class (constructor/`load`/`root`); the
//! `psb://<psbfile>/<key>` storage media lives in krkr-core's filesystem.

use std::rc::Rc;

use krkr_core::filesystem::psbfile::PsbFileData;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

struct PsbFileState {
    file: Option<Rc<PsbFileData>>,
    root: Option<Value>,
}

impl Default for PsbFileState {
    fn default() -> Self {
        PsbFileState {
            file: None,
            root: None,
        }
    }
}

impl tjs2::NativeState for PsbFileState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(Value::Object(id)) = &self.root {
            out.push(*id);
        }
    }
}

fn set_loaded(vm: &mut Vm, this: ObjId, data: PsbFileData) {
    if let Ok(mut st) = vm.native_state_mut::<PsbFileState>(this) {
        st.file = Some(Rc::new(data));
        st.root = None;
    }
}

fn load_path(vm: &mut Vm, this: ObjId, path: &str) -> bool {
    let raw = krkr_core::main::plugin::storage_read_vm(vm, path);
    let Some(raw) = raw else {
        return false;
    };
    match PsbFileData::load(&raw) {
        Some(data) => {
            set_loaded(vm, this, data);
            true
        }
        None => false,
    }
}

fn psbfile_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    if args.len() != 1 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    match &args[0] {
        Value::String(s) => {
            let ok = load_path(vm, this, s);
            Ok(Value::bool(ok))
        }
        Value::Octet(bytes) => match PsbFileData::load(bytes) {
            Some(data) => {
                set_loaded(vm, this, data);
                Ok(Value::bool(true))
            }
            None => Ok(Value::bool(false)),
        },
        _ => Err(TjsThrow::error("bad parameter count")),
    }
}

fn psbfile_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() != 1 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    match &args[0] {
        Value::String(s) => Ok(Value::bool(load_path(vm, this, s))),
        // Reference: octet streams are not implemented for load().
        Value::Octet(_) => Ok(Value::Void),
        _ => Err(TjsThrow::error("invalid parameter")),
    }
}

fn psbfile_get_root(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let file = vm.native_state::<PsbFileState>(this)?.file.clone();
    let Some(file) = file else {
        return Ok(Value::Void);
    };
    if let Ok(st) = vm.native_state::<PsbFileState>(this) {
        if let Some(r) = &st.root {
            return Ok(r.clone());
        }
    }
    let value = file.root_value(vm);
    if let Ok(mut st) = vm.native_state_mut::<PsbFileState>(this) {
        st.root = Some(value.clone());
    }
    Ok(value)
}

native_class! {
    class PsbFileClass: PSBFILE_CLASS {
        name: "PSBFile";
        state: PsbFileState;
        construct: psbfile_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "load" => psbfile_load),
            (getter "root" => psbfile_get_root),
        }
    }
}

fn register_psbfile(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&PSBFILE_CLASS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "psbfile.dll",
    register: register_psbfile,
    unregister: None,
};
