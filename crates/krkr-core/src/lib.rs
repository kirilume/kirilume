//! `krkr-core` — Kirikiri engine core.
//!
//! Layered like `krkrsdl3`:
//! * [`main`] — main loop, winit event handling, host state and plugin registry;
//! * [`filesystem`] — XP3 archive reader and storage resolution;
//! * [`media`] — images, fonts, audio decoding/mixing and video/movie backends;
//! * [`classes`] — native class bindings (`System`, `Layer`, `Window`, ...);
//! * [`render`] — software blitting/compositing, transitions and GPU presentation.

// Module `main` mirrors the reference krkr layout (`krkr_core::main::*`).
#![allow(special_module_name)]

pub mod util;

pub mod classes;
pub mod filesystem;
pub mod main;
pub mod media;
pub mod render;

pub use filesystem::StorageManager;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub use main::run_game;
/// TJS2 VM types, re-exported so embedding hosts can name `&mut tjs2::Vm`
/// in modal input pumps (`main::embed::set_modal_pump`).
pub use tjs2;
