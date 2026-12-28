//! Rust-native Kirikiri internal plugins.
//!
//! One module (file or folder) per plugin under `src/`, matching the original
//! `plugins/` tree:
//! * [`extrans`] — transition handler providers (`extrans.dll`);
//! * [`kirikiroid2`] — `_str_ord` global and Kirikiroid2 compatibility hooks
//!   (`kirikiroid2.dll`);
//! * [`csvparser`] — `CSVParser` native class (`csvParser.dll`).
//! * future plugins (e.g. `emoteplayer`, `win32dialog`) are added as sibling
//!   modules with their own internal plugin definitions.
//!
//! The XP3 filter (`xp3filter.tjs`) is built into `krkr-core::filesystem`.

#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

pub mod addfont;
pub mod alphamovie;
pub mod autotest;
pub mod csvparser;
pub mod dirlist;
pub mod drawdevice_d2d;
pub mod drawdevice_d3d;
pub mod emoteplayer;
pub mod expat;
pub mod extnagano;
pub mod extrans;
pub mod fftgraph;
pub mod fstat;
pub mod getabout;
pub mod getsample;
pub mod gfxeffect;
pub mod json;
pub mod kagparser_ex;
pub mod kagparser_ext;
pub mod kirikiroid2;
pub mod layerex_areaaverage;
pub mod layerex_btoa;
pub mod layerex_image;
pub mod layerex_movie;
pub mod layerexdraw;
pub mod layer_stw_copy;
pub mod lzfs;
pub mod packinone;
pub mod perspective;
pub mod psbfile;
mod transition_util;
pub mod textrender;
pub mod savestruct;
pub mod scriptsex;
pub mod shrinkcopy;
pub mod util_generic;
pub mod varfile;
pub mod windowex;
pub mod win32dialog;
pub mod xp3filter;

/// Register every Rust-native internal plugin with the runtime registry.
pub fn register_plugins() {
    krkr_core::main::register_plugin(&extrans::PLUGIN);
    krkr_core::main::register_plugin(&extnagano::PLUGIN);
    krkr_core::main::register_plugin(&kirikiroid2::PLUGIN);
    krkr_core::main::register_plugin(&csvparser::PLUGIN);
    krkr_core::main::register_plugin(&layerex_btoa::PLUGIN);
    krkr_core::main::register_plugin(&layerex_image::PLUGIN);
    krkr_core::main::register_plugin(&layerex_movie::PLUGIN);
    krkr_core::main::register_plugin(&layerexdraw::PLUGIN);
    krkr_core::main::register_plugin(&layer_stw_copy::PLUGIN);
    krkr_core::main::register_plugin(&savestruct::PLUGIN);
    krkr_core::main::register_plugin(&emoteplayer::EMOTEPLAYER_PLUGIN);
    krkr_core::main::register_plugin(&emoteplayer::MOTIONPLAYER_PLUGIN);
    krkr_core::main::register_plugin(&emoteplayer::MOTIONPLAYER_NOD3D_PLUGIN);
    krkr_core::main::register_plugin(&kagparser_ex::KAGPARSEREX_PLUGIN);
    krkr_core::main::register_plugin(&kagparser_ex::KAGPARSEREXB_PLUGIN);
    krkr_core::main::register_plugin(&kagparser_ext::EXTKAGPARSER_PLUGIN);
    krkr_core::main::register_plugin(&scriptsex::PLUGIN);
    krkr_core::main::register_plugin(&windowex::PLUGIN);
    krkr_core::main::register_plugin(&psbfile::PLUGIN);
    krkr_core::main::register_plugin(&textrender::PLUGIN);
    krkr_core::main::register_plugin(&win32dialog::PLUGIN);
    krkr_core::main::register_plugin(&drawdevice_d3d::PLUGIN);
    krkr_core::main::register_plugin(&drawdevice_d3d::PLUGIN_Z);
    krkr_core::main::register_plugin(&packinone::PLUGIN);
    krkr_core::main::register_plugin(&packinone::LAYEREX_RASTER_PLUGIN);
    krkr_core::main::register_plugin(&drawdevice_d2d::PLUGIN);
    krkr_core::main::register_plugin(&drawdevice_d2d::PLUGIN_M);
    krkr_core::main::register_plugin(&alphamovie::PLUGIN);
    krkr_core::main::register_plugin(&addfont::PLUGIN);
    krkr_core::main::register_plugin(&autotest::PLUGIN);
    krkr_core::main::register_plugin(&dirlist::PLUGIN);
    krkr_core::main::register_plugin(&expat::PLUGIN);
    krkr_core::main::register_plugin(&fftgraph::PLUGIN);
    krkr_core::main::register_plugin(&getabout::PLUGIN);
    krkr_core::main::register_plugin(&getsample::PLUGIN);
    krkr_core::main::register_plugin(&gfxeffect::PLUGIN);
    krkr_core::main::register_plugin(&lzfs::PLUGIN);
    krkr_core::main::register_plugin(&shrinkcopy::PLUGIN);
    krkr_core::main::register_plugin(&util_generic::PLUGIN);
    krkr_core::main::register_plugin(&layerex_areaaverage::PLUGIN);
    krkr_core::main::register_plugin(&perspective::PLUGIN);
    krkr_core::main::register_plugin(&xp3filter::PLUGIN);
    krkr_core::main::register_plugin(&fstat::PLUGIN);
    krkr_core::main::register_plugin(&json::PLUGIN);
    krkr_core::main::register_plugin(&varfile::PLUGIN);
}
