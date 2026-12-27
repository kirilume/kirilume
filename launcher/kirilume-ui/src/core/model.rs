use serde::{Deserialize, Serialize};

/// A game in the library. `path` is the launch target handed to the engine
/// (a directory, an `.xp3` archive, ...); `install_dir` is the folder that
/// contains it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Game {
    pub id: i64,
    pub path: String,
    pub install_dir: String,
    pub title: String,
    pub engine: String,
    pub engine_override: Option<String>,
    pub tags: Vec<String>,
    pub cover_path: Option<String>,
    pub added_at: i64,
    pub last_played_at: Option<i64>,
    pub total_play_seconds: i64,
    pub play_count: i64,
}

impl Game {
    /// Engine actually used for launching (manual override wins).
    pub fn effective_engine(&self) -> &str {
        self.engine_override
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.engine)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    pub id: i64,
    pub game_id: i64,
    pub engine: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_seconds: Option<i64>,
    pub exit_code: Option<i32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub session_id: i64,
    pub game_id: i64,
    pub title: String,
    pub engine: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_seconds: Option<i64>,
    pub exit_code: Option<i32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndedInfo {
    pub session_id: i64,
    pub game_id: i64,
    pub title: String,
    pub duration_seconds: i64,
    pub exit_code: Option<i32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanDir {
    pub path: String,
    pub depth: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Path to the engine executable. Empty = auto-detect next to the launcher
    /// or from `PATH`.
    pub krkr_bin: String,
    /// Folders remembered for quick rescans.
    pub scan_dirs: Vec<ScanDir>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    /// Newly added games.
    pub added: Vec<Game>,
    /// Recognized games that were already in the library.
    pub skipped: u32,
    pub scanned_dirs: u32,
    /// True when the 2000-directory fuse stopped the scan early.
    pub limit_hit: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub total_games: u32,
    pub total_play_seconds: i64,
    pub total_sessions: u32,
    pub last_7d_seconds: i64,
    pub top_games: Vec<TopGame>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TopGame {
    pub game_id: i64,
    pub title: String,
    pub total_play_seconds: i64,
    pub play_count: i64,
}
