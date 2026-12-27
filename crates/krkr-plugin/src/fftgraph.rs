//! `fftgraph.dll` plugin: defines the global `drawFFTGraph` placeholder
//! function, matching the reference plugin's empty script function.

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{ObjId, TjsThrow, Value, Vm};

fn draw_fft_graph(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let f = ctx.vm().make_native_fn(draw_fft_graph);
    ctx.register_global("drawFFTGraph", f)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "fftgraph.dll",
    register,
    unregister: None,
};
