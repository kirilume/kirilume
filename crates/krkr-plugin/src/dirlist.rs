//! `dirlist.dll` plugin: global `getDirList(dir)` returning lower-cased
//! directory entry names.

use std::path::PathBuf;

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{ObjId, TjsThrow, Value, Vm};

fn get_dir_list(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dir = tjs2::ops::to_string(&args[0]);
    if !dir.ends_with('/') {
        return Err(TjsThrow::error(
            "'/' must be specified at the end of given directory name.",
        ));
    }
    let path = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let hb = h.borrow();
        let norm = hb.storage.normalize_name(&dir);
        let p = PathBuf::from(&norm);
        if p.is_absolute() {
            p
        } else {
            hb.storage.base_dir.join(norm.trim_end_matches('/'))
        }
    };
    let mut names = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&path) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
            names.push(Value::string(name));
        }
    }
    Ok(tjs2::new_array(vm, names))
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let f = ctx.vm().make_native_fn(get_dir_list);
    ctx.register_global("getDirList", f)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "dirlist.dll",
    register,
    unregister: None,
};
