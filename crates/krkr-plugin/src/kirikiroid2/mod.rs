//! Rust port of the original internal `kirikiroid2.dll` plugin
//! (`plugins/Kirikiroid2/`): `_str_ord`, `Storages.setTextEncoding` (provided
//! by the core `Storages` class) and TAR/ZIP archive handlers.

mod archive;

use std::sync::Arc;

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{ObjId, TjsThrow, Value, Vm};

/// `_str_ord(value)`: Unicode code point of the first character of a string,
/// or the argument unchanged for non-strings (`krkr_str_ord`).
fn krkr_str_ord(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(arg) = args.first() else {
        return Err(TjsThrow::error("invalid call"));
    };
    match arg {
        Value::String(s) => {
            let code = s.chars().next().map(|c| c as i64).unwrap_or(0);
            Ok(Value::Integer(code))
        }
        other => Ok(other.clone()),
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let f = ctx.vm().make_native_fn(krkr_str_ord);
    ctx.register_global("_str_ord", f)?;
    ctx.register_archive_format(Arc::new(archive::TarFormat))?;
    ctx.register_archive_format(Arc::new(archive::ZipFormat))?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "kirikiroid2.dll",
    register,
    unregister: None,
};
