//! Rust port of the original `extNagano.dll` transition plugin.
//!
//! Registers the twelve transition handler providers restored by the reference
//! `plugins/extNagano/extNagano.cpp`: `3duniversal`, `blurfade`, `scanline`,
//! `zoomfade`, `rgbfade`, `spin`, `flutter`, `book`, `imagewipe`, `honeyturn`,
//! `morphing` and `multiripple`.

use std::sync::Arc;

use krkr_core::main::plugin::TransitionProvider;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::TjsThrow;

mod blurfade;
mod book;
mod flutter;
mod honeyturn;
mod imagewipe;
mod morphing;
mod multiripple;
mod rgbfade;
mod rule;
mod scanline;
mod spin;
mod universal3d;
mod zoomfade;

fn register_transitions(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let providers: [Arc<dyn TransitionProvider>; 12] = [
        Arc::new(universal3d::Universal3dProvider),
        Arc::new(blurfade::BlurFadeProvider),
        Arc::new(scanline::ScanLineProvider),
        Arc::new(zoomfade::ZoomFadeProvider),
        Arc::new(rgbfade::RgbFadeProvider),
        Arc::new(spin::SpinProvider),
        Arc::new(flutter::FlutterProvider),
        Arc::new(book::BookProvider),
        Arc::new(imagewipe::ImageWipeProvider),
        Arc::new(honeyturn::HoneyTurnProvider),
        Arc::new(morphing::MorphingProvider),
        Arc::new(multiripple::MultiRippleProvider),
    ];
    for provider in providers {
        ctx.register_transition_provider(provider)?;
    }
    Ok(())
}

/// Internal plugin definition for `Plugins.link("extNagano.dll")`.
pub static PLUGIN: PluginDef = PluginDef {
    name: "extNagano.dll",
    register: register_transitions,
    unregister: None,
};
