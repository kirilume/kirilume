//! Main loop, event management and engine host state.

pub mod app;
pub mod embed;
pub mod events;
pub mod host;
pub mod host_ui;
pub mod input;
pub mod plugin;
pub mod velocity;

pub use app::run_game;
#[cfg(target_os = "android")]
pub use app::run_game_android;
pub use app::request_exit;
pub use embed::{EmbeddedGame, TouchKind};
pub use host::{Host, HostHandle};
pub use host_ui::{set_host_ui, HostMenuItem, HostUi, HostUiCtx};
pub use plugin::{
    register_plugin, PluginContext, PluginDef, TransitionFrame, TransitionHandler,
    TransitionProvider, TransitionRequest, TransitionSetup,
};
