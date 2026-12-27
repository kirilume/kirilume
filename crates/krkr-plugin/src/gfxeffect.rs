//! `gfxEffect.dll` plugin: defines the script class `gfxFire` as the reference
//! `gfxEffect.cpp` / `gfxFire.cpp` do.

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::TjsThrow;

const SCRIPT: &str = r#"
class gfxFire {
  function gfxFire() {
    Debug.message('gfxFire construct');
  }
  function finalize() {
    Debug.message('gfxFire finalize');
  }
};
"#;

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let _ = ctx.vm().eval_source(SCRIPT)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "gfxEffect.dll",
    register,
    unregister: None,
};
