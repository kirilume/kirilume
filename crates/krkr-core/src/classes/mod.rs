//! Native classes exposed by the Kirikiri runtime.
//!
//! All of them use the crate's `native_class!` / `NativeClassDef` machinery:
//! methods are plain Rust fn pointers, per-instance data lives in the
//! `NativeStore` and engine-global data lives in the shared `Host` handle.

pub mod audio;
pub mod bitmap;
pub mod font;
pub mod image_ops;
pub mod kagparser;
pub mod layer;
pub mod layer_core;
pub mod layer_input;
pub mod layer_methods;
pub mod layer_movie;
pub mod menu;
pub mod system;
pub mod timer;
pub mod tree_owner;
pub mod video;
pub mod window;

use tjs2::{TjsThrow, Value, Vm};

use crate::main::host::HostHandle;

pub fn install(vm: &mut Vm, host: HostHandle) -> Result<(), TjsThrow> {
    let defs = [
        &system::SYSTEM_CLASS,
        &kagparser::KAGPARSER_CLASS,
        &system::DEBUG_CLASS,
        &system::CONTROLLER_CLASS,
        &system::CONSOLE_CLASS,
        &system::STORAGES_CLASS,
        &system::SCRIPTS_CLASS,
        &system::PLUGINS_CLASS,
        &system::CLIPBOARD_CLASS,
        &system::PAD_CLASS,
        &font::FONT_CLASS,
        &timer::TIMER_CLASS,
        &timer::ASYNC_TRIGGER_CLASS,
        &window::WINDOW_CLASS,
        &layer::LAYER_CLASS,
        &bitmap::BITMAP_CLASS,
        &bitmap::RECT_CLASS,
        &bitmap::IMAGE_FUNCTION_CLASS,
        &tree_owner::BITMAP_LAYER_TREE_OWNER_CLASS,
        &audio::WAVE_SOUND_BUFFER_CLASS,
        &audio::WAVE_FLAGS_CLASS,
        &audio::CDDA_SOUND_BUFFER_CLASS,
        &audio::MIDI_SOUND_BUFFER_CLASS,
        &video::VIDEO_OVERLAY_CLASS,
        &menu::MENU_ITEM_CLASS,
    ];
    for def in defs {
        vm.register_native_class(def)?;
    }
    // VideoOverlay is registered last; WaveSoundBuffer lives in the audio
    // module (registered when present).
    Ok(())
}
