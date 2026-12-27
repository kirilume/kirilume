//! `expat.dll` plugin definition (empty init/done in the reference).

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::TjsThrow;

fn register(_ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "expat.dll",
    register,
    unregister: None,
};
