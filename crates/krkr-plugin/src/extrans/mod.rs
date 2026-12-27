//! Rust port of the original `extrans.dll` transition plugin.
//!
//! Registers the transition handler providers `wave`, `mosaic`, `turn`,
//! `rotatezoom`, `rotatevanish`, `rotateswap` and `ripple` (see
//! `plugins/extrans/extrans.cpp`), each ported from its corresponding
//! `plugins/extrans/*.cpp` source.

use std::sync::Arc;

use krkr_core::main::{PluginContext, PluginDef};
use krkr_core::main::plugin::TransitionProvider;
use tjs2::TjsThrow;

mod mosaic;
mod ripple;
mod rotate;
mod turn;
mod turntrans_table;
mod wave;

fn register_transitions(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let providers: [Arc<dyn TransitionProvider>; 7] = [
        Arc::new(wave::WaveProvider),
        Arc::new(mosaic::MosaicProvider),
        Arc::new(turn::TurnProvider),
        Arc::new(rotate::RotateZoomProvider),
        Arc::new(rotate::RotateVanishProvider),
        Arc::new(rotate::RotateSwapProvider),
        Arc::new(ripple::RippleProvider),
    ];
    for provider in providers {
        ctx.register_transition_provider(provider)?;
    }
    Ok(())
}

fn unregister_transitions() {
    ripple::clear_table_cache();
}

/// Internal plugin definition for `Plugins.link("extrans.dll")`.
pub static PLUGIN: PluginDef = PluginDef {
    name: "extrans.dll",
    register: register_transitions,
    unregister: Some(unregister_transitions),
};
