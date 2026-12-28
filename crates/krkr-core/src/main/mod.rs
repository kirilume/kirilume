//! Main loop, event management and engine host state.

// The standalone winit host (`app`) relies on `EventLoopExtRunOnDemand`,
// which winit does not provide on iOS; iOS hosts embed the engine through
// `EmbeddedGame` instead.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub mod app;
pub mod boot;
pub mod embed;
pub mod events;
pub mod host;
pub mod host_ui;
pub mod input;
pub mod plugin;
pub mod velocity;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub use app::run_game;
#[cfg(target_os = "android")]
pub use app::run_game_android;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub use app::request_exit;
pub use boot::handle_script_error;
pub use embed::{EmbeddedGame, TouchKind};
pub use host::{Host, HostHandle};
pub use host_ui::{set_host_ui, HostMenuItem, HostUi, HostUiCtx};
pub use plugin::{
    register_plugin, PluginContext, PluginDef, TransitionFrame, TransitionHandler,
    TransitionProvider, TransitionRequest, TransitionSetup,
};
