//! Launcher library core (merged from the former `launcher-core` crate).
//!
//! * [`engine`] — engine registry + detectors (krkr: XP3 / `startup.tjs`)
//! * [`store`] — library, scanning, covers, sessions/playtime, settings
//! * [`model`] — serde models shared with the UI (camelCase JSON)

pub mod engine;
pub mod error;
pub mod model;
pub mod store;
pub mod xp3;

pub use engine::{
    is_xp3_file, EngineDetector, EngineInfo, EngineRegistry, KrkrDetector, KRKR_ENGINE_ID,
    MAX_SCAN_DEPTH, SCAN_DIR_LIMIT, XP3_MAGIC,
};
pub use error::CoreError;
pub use model::{
    Game, HistoryEntry, ScanDir, ScanReport, Session, SessionEndedInfo, Settings, Stats, TopGame,
};
pub use store::LauncherCore;

/// Seconds since the Unix epoch.
pub fn now_unix() -> i64 {
    crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
