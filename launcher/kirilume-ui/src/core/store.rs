#[cfg(not(target_arch = "wasm32"))]
use std::fs;

#[cfg(target_arch = "wasm32")]
mod fs {
    //! In-memory stand-in for std::fs so the launcher UI runs in the browser
    //! (settings/cover library persist for the session only; native builds
    //! keep std::fs).
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};

    thread_local! {
        static FILES: RefCell<HashMap<PathBuf, Vec<u8>>> = RefCell::new(HashMap::new());
    }

    fn not_found() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "wasm memory fs: not found")
    }

    pub fn create_dir_all(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn read_to_string(path: &Path) -> io::Result<String> {
        FILES.with(|f| {
            f.borrow()
                .get(path)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .ok_or_else(not_found)
        })
    }

    pub fn write(path: &Path, data: impl AsRef<[u8]>) -> io::Result<()> {
        FILES.with(|f| {
            f.borrow_mut().insert(path.to_path_buf(), data.as_ref().to_vec());
        });
        Ok(())
    }

    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        FILES.with(|f| {
            let mut m = f.borrow_mut();
            let data = m.remove(from).ok_or_else(not_found)?;
            m.insert(to.to_path_buf(), data);
            Ok(())
        })
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        FILES.with(|f| f.borrow_mut().remove(path).map(|_| ()).ok_or_else(not_found))
    }

    pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
        FILES.with(|f| {
            let mut m = f.borrow_mut();
            let data = m.get(from).cloned().ok_or_else(not_found)?;
            let len = data.len() as u64;
            m.insert(to.to_path_buf(), data);
            Ok(len)
        })
    }
}
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::engine::{
    normalize_path, EngineInfo, EngineRegistry, MAX_SCAN_DEPTH, SCAN_DIR_LIMIT,
};
use super::error::CoreError;
use super::model::{
    Game, HistoryEntry, ScanDir, ScanReport, Session, SessionEndedInfo, Settings, Stats, TopGame,
};

const STORE_VERSION: u32 = 1;
const MAX_TAGS: usize = 12;
const COVER_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif"];

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
struct StoreData {
    version: u32,
    next_game_id: i64,
    next_session_id: i64,
    games: Vec<Game>,
    sessions: Vec<Session>,
    settings: Settings,
}

impl Default for StoreData {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            next_game_id: 1,
            next_session_id: 1,
            games: Vec::new(),
            sessions: Vec::new(),
            settings: Settings::default(),
        }
    }
}

/// Engine-agnostic launcher core: library, scan, sessions/playtime, settings.
/// Persistence is a single JSON file rewritten atomically (tmp + rename).
pub struct LauncherCore {
    store_path: PathBuf,
    covers_dir: PathBuf,
    data: StoreData,
    registry: EngineRegistry,
}

impl LauncherCore {
    /// Open (or create) the store. Dangling sessions left by a crash are
    /// closed with zero duration so history never shows an endless session.
    pub fn open(store_path: impl Into<PathBuf>, covers_dir: impl Into<PathBuf>) -> Result<Self, CoreError> {
        let store_path = store_path.into();
        let covers_dir = covers_dir.into();
        if let Some(parent) = store_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir_all(&covers_dir)?;

        let existed = store_path.exists();
        let data: StoreData = if existed {
            let text = fs::read_to_string(&store_path)?;
            if text.trim().is_empty() {
                StoreData::default()
            } else {
                serde_json::from_str(&text)?
            }
        } else {
            StoreData::default()
        };

        let mut core = Self {
            store_path,
            covers_dir,
            data,
            registry: EngineRegistry::with_builtin(),
        };
        let repaired = core.reap_dangling_sessions();
        if repaired > 0 || !existed {
            core.save()?;
        }
        Ok(core)
    }

    fn save(&self) -> Result<(), CoreError> {
        let json = serde_json::to_vec_pretty(&self.data)?;
        let tmp = self.store_path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &self.store_path)?;
        Ok(())
    }

    fn reap_dangling_sessions(&mut self) -> u32 {
        let mut count = 0;
        for session in &mut self.data.sessions {
            if session.ended_at.is_none() {
                session.ended_at = Some(session.started_at);
                session.duration_seconds = Some(0);
                session.exit_code = None;
                count += 1;
            }
        }
        count
    }

    // ---------- library ----------

    pub fn engines(&self) -> Vec<EngineInfo> {
        self.registry.engines()
    }

    pub fn list_games(&self) -> Vec<Game> {
        let mut games: Vec<Game> = self.data.games.clone();
        games.sort_by(|a, b| {
            let a_played = a.last_played_at.unwrap_or(i64::MIN);
            let b_played = b.last_played_at.unwrap_or(i64::MIN);
            b_played
                .cmp(&a_played)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        games
    }

    pub fn game(&self, id: i64) -> Option<&Game> {
        self.data.games.iter().find(|g| g.id == id)
    }

    fn game_mut(&mut self, id: i64) -> Result<&mut Game, CoreError> {
        self.data
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or_else(|| CoreError::not_found(format!("游戏 #{}", id)))
    }

    fn add_game_internal(&mut self, detected: super::engine::DetectedGame, now: i64) -> Option<Game> {
        let path = normalize_path(&detected.launch_target);
        let path_str = path.to_string_lossy().into_owned();
        if self.data.games.iter().any(|g| g.path == path_str) {
            return None;
        }
        let install_dir = normalize_path(&detected.install_dir)
            .to_string_lossy()
            .into_owned();
        let id = self.data.next_game_id;
        self.data.next_game_id += 1;
        let game = Game {
            id,
            path: path_str,
            install_dir,
            title: detected.title,
            engine: detected.engine,
            engine_override: None,
            tags: Vec::new(),
            cover_path: None,
            added_at: now,
            last_played_at: None,
            total_play_seconds: 0,
            play_count: 0,
        };
        self.data.games.push(game.clone());
        Some(game)
    }

    /// Scan `root` for games and add new ones to the library.
    ///
    /// `depth` (1..=6) controls how far we descend through non-game folders:
    /// 1 inspects only direct subdirectories, N keeps drilling through
    /// "collection" folders. A folder that is itself a game is added and not
    /// descended into. At most [`SCAN_DIR_LIMIT`] directories are inspected.
    pub fn scan_directory(&mut self, root: &Path, depth: u32, now: i64) -> Result<ScanReport, CoreError> {
        let root = normalize_path(root);
        if !root.exists() {
            return Err(CoreError::not_found(format!("目录不存在: {}", root.display())));
        }
        let mut report = ScanReport::default();

        if root.is_file() {
            report.scanned_dirs = 1;
            if let Some(detected) = self.registry.detect_path(&root) {
                match self.add_game_internal(detected, now) {
                    Some(game) => report.added.push(game),
                    None => report.skipped += 1,
                }
            }
            if !report.added.is_empty() {
                self.save()?;
            }
            return Ok(report);
        }

        // A directory that is itself a game wins; do not look inside it.
        if let Some(detected) = self.registry.detect_dir(&root) {
            report.scanned_dirs = 1;
            match self.add_game_internal(detected, now) {
                Some(game) => report.added.push(game),
                None => report.skipped += 1,
            }
            if !report.added.is_empty() {
                self.save()?;
            }
            return Ok(report);
        }

        let depth = depth.clamp(1, MAX_SCAN_DEPTH);
        let mut visited: u32 = 1; // the root itself
        report.scanned_dirs = 1;
        let mut frontier: Vec<(PathBuf, u32)> = subdirs(&root)
            .into_iter()
            .map(|dir| (dir, 0u32))
            .collect();
        let mut index = 0usize;
        while index < frontier.len() {
            let (dir, level) = frontier[index].clone();
            index += 1;
            if visited >= SCAN_DIR_LIMIT {
                report.limit_hit = true;
                break;
            }
            visited += 1;
            report.scanned_dirs += 1;
            if let Some(detected) = self.registry.detect_dir(&dir) {
                match self.add_game_internal(detected, now) {
                    Some(game) => report.added.push(game),
                    None => report.skipped += 1,
                }
                continue;
            }
            if level + 1 < depth {
                for sub in subdirs(&dir) {
                    frontier.push((sub, level + 1));
                }
            }
        }
        if !report.added.is_empty() {
            self.save()?;
        }
        Ok(report)
    }

    pub fn update_game(
        &mut self,
        id: i64,
        title: Option<String>,
        tags: Option<Vec<String>>,
        engine_override: Option<String>,
    ) -> Result<Game, CoreError> {
        if let Some(t) = &title {
            if t.trim().is_empty() {
                return Err(CoreError::invalid("游戏标题不能为空"));
            }
        }
        if let Some(ov) = &engine_override {
            let ov = ov.trim();
            if !ov.is_empty() && self.registry.detector(ov).is_none() {
                return Err(CoreError::invalid(format!("未知引擎: {}", ov)));
            }
        }
        let out = {
            let game = self.game_mut(id)?;
            if let Some(t) = title {
                game.title = t.trim().to_string();
            }
            if let Some(tags) = tags {
                let mut cleaned: Vec<String> = Vec::new();
                for tag in tags {
                    let tag = tag.trim().to_string();
                    if tag.is_empty() || cleaned.contains(&tag) {
                        continue;
                    }
                    cleaned.push(tag);
                }
                if cleaned.len() > MAX_TAGS {
                    return Err(CoreError::invalid(format!("标签最多 {} 个", MAX_TAGS)));
                }
                game.tags = cleaned;
            }
            if let Some(ov) = engine_override {
                let ov = ov.trim();
                game.engine_override = if ov.is_empty() {
                    None
                } else {
                    Some(ov.to_string())
                };
            }
            game.clone()
        };
        self.save()?;
        Ok(out)
    }

    /// Manually override a game's launch target (e.g. pick `启动游戏.xp3` when
    /// auto-detection chose another archive). The target must be recognizable
    /// by the engine registry (an `.xp3` archive or a game folder).
    pub fn set_launch_target(&mut self, id: i64, target: &Path) -> Result<Game, CoreError> {
        let normalized = normalize_path(target);
        if !normalized.exists() {
            return Err(CoreError::not_found(format!("路径不存在: {}", target.display())));
        }
        if normalized.is_file() {
            if super::engine::is_patch_archive(&normalized) {
                return Err(CoreError::invalid(
                    "这是补丁包（patch*.xp3），不能单独启动，请选择游戏主包",
                ));
            }
            if super::engine::has_ext_ci(&normalized, "xp3")
                && !super::xp3::xp3_contains_entry(&normalized, "startup.tjs")
            {
                return Err(CoreError::invalid("该压缩包里没有 startup.tjs，不是游戏主包"));
            }
        }
        let detected = self
            .registry
            .detect_path(&normalized)
            .ok_or_else(|| CoreError::not_a_game(&target))?;
        let install_dir = if normalized.is_dir() {
            normalized.clone()
        } else {
            normalized
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| normalized.clone())
        };
        let path_str = normalized.to_string_lossy().into_owned();
        let install_str = install_dir.to_string_lossy().into_owned();
        let out = {
            let game = self.game_mut(id)?;
            game.path = path_str;
            game.install_dir = install_str;
            game.engine = detected.engine;
            game.clone()
        };
        self.save()?;
        Ok(out)
    }

    pub fn remove_game(&mut self, id: i64) -> Result<Game, CoreError> {
        let index = self
            .data
            .games
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| CoreError::not_found(format!("游戏 #{}", id)))?;
        let game = self.data.games.remove(index);
        self.data.sessions.retain(|s| s.game_id != id);
        if let Some(cover) = &game.cover_path {
            self.remove_cover_file(cover);
        }
        self.save()?;
        Ok(game)
    }

    // ---------- covers ----------

    fn remove_cover_file(&self, path: &str) {
        let p = Path::new(path);
        if p.starts_with(&self.covers_dir) {
            let _ = fs::remove_file(p);
        }
    }

    /// Copy `src` into the managed covers folder and point the game at it.
    pub fn set_cover(&mut self, id: i64, src: &Path) -> Result<Game, CoreError> {
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !COVER_EXTS.contains(&ext.as_str()) {
            return Err(CoreError::invalid(format!(
                "不支持的封面格式: {}",
                if ext.is_empty() { "(无扩展名)".to_string() } else { format!(".{}", ext) }
            )));
        }
        if !src.is_file() {
            return Err(CoreError::not_found(format!("封面文件: {}", src.display())));
        }
        let covers_dir = self.covers_dir.clone();
        fs::create_dir_all(&covers_dir)?;
        let dest = covers_dir.join(format!("game_{}.{}", id, ext));
        let old = self
            .game(id)
            .ok_or_else(|| CoreError::not_found(format!("游戏 #{}", id)))?
            .cover_path
            .clone();
        fs::copy(src, &dest)?;
        let dest_str = dest.to_string_lossy().into_owned();
        let out = {
            let game = self.game_mut(id)?;
            game.cover_path = Some(dest_str.clone());
            game.clone()
        };
        if let Some(old) = old {
            if old != dest_str {
                self.remove_cover_file(&old);
            }
        }
        self.save()?;
        Ok(out)
    }

    pub fn clear_cover(&mut self, id: i64) -> Result<Game, CoreError> {
        let old = self
            .game(id)
            .ok_or_else(|| CoreError::not_found(format!("游戏 #{}", id)))?
            .cover_path
            .clone();
        let out = {
            let game = self.game_mut(id)?;
            game.cover_path = None;
            game.clone()
        };
        if let Some(old) = old {
            self.remove_cover_file(&old);
        }
        self.save()?;
        Ok(out)
    }

    // ---------- sessions / playtime ----------

    pub fn begin_session(&mut self, game_id: i64, now: i64) -> Result<Session, CoreError> {
        let engine = {
            let game = self.game_mut(game_id)?;
            game.play_count += 1;
            game.last_played_at = Some(now);
            game.effective_engine().to_string()
        };
        let id = self.data.next_session_id;
        self.data.next_session_id += 1;
        let session = Session {
            id,
            game_id,
            engine,
            started_at: now,
            ended_at: None,
            duration_seconds: None,
            exit_code: None,
        };
        self.data.sessions.push(session.clone());
        self.save()?;
        Ok(session)
    }

    pub fn end_session(
        &mut self,
        session_id: i64,
        exit_code: Option<i32>,
        now: i64,
    ) -> Result<SessionEndedInfo, CoreError> {
        let index = self
            .data
            .sessions
            .iter()
            .position(|s| s.id == session_id)
            .ok_or_else(|| CoreError::not_found(format!("会话 #{}", session_id)))?;
        if self.data.sessions[index].ended_at.is_some() {
            return Err(CoreError::invalid("会话已经结束"));
        }
        let started_at = self.data.sessions[index].started_at;
        let game_id = self.data.sessions[index].game_id;
        let duration = (now - started_at).max(0);
        {
            let session = &mut self.data.sessions[index];
            session.ended_at = Some(now);
            session.duration_seconds = Some(duration);
            session.exit_code = exit_code;
        }
        let title = match self.data.games.iter_mut().find(|g| g.id == game_id) {
            Some(game) => {
                game.total_play_seconds += duration;
                game.title.clone()
            }
            None => String::from("（已移除的游戏）"),
        };
        self.save()?;
        Ok(SessionEndedInfo {
            session_id,
            game_id,
            title,
            duration_seconds: duration,
            exit_code,
        })
    }

    pub fn history(&self, limit: usize) -> Vec<HistoryEntry> {
        let mut sessions: Vec<&Session> = self.data.sessions.iter().collect();
        sessions.sort_by(|a, b| b.started_at.cmp(&a.started_at).then(b.id.cmp(&a.id)));
        sessions
            .into_iter()
            .take(limit)
            .map(|s| {
                let title = self
                    .data
                    .games
                    .iter()
                    .find(|g| g.id == s.game_id)
                    .map(|g| g.title.clone())
                    .unwrap_or_else(|| String::from("（已移除的游戏）"));
                HistoryEntry {
                    session_id: s.id,
                    game_id: s.game_id,
                    title,
                    engine: s.engine.clone(),
                    started_at: s.started_at,
                    ended_at: s.ended_at,
                    duration_seconds: s.duration_seconds,
                    exit_code: s.exit_code,
                }
            })
            .collect()
    }

    pub fn stats(&self, now: i64) -> Stats {
        let week_ago = now - 7 * 86_400;
        let mut last_7d = 0i64;
        for session in &self.data.sessions {
            if session.started_at >= week_ago {
                if let Some(duration) = session.duration_seconds {
                    last_7d += duration;
                }
            }
        }
        let mut top: Vec<TopGame> = self
            .data
            .games
            .iter()
            .filter(|g| g.total_play_seconds > 0)
            .map(|g| TopGame {
                game_id: g.id,
                title: g.title.clone(),
                total_play_seconds: g.total_play_seconds,
                play_count: g.play_count,
            })
            .collect();
        top.sort_by(|a, b| b.total_play_seconds.cmp(&a.total_play_seconds));
        top.truncate(5);
        Stats {
            total_games: self.data.games.len() as u32,
            total_play_seconds: self.data.games.iter().map(|g| g.total_play_seconds).sum(),
            total_sessions: self.data.sessions.len() as u32,
            last_7d_seconds: last_7d,
            top_games: top,
        }
    }

    // ---------- settings ----------

    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    pub fn covers_dir(&self) -> &Path {
        &self.covers_dir
    }

    pub fn settings(&self) -> &Settings {
        &self.data.settings
    }

    pub fn update_settings(
        &mut self,
        krkr_bin: Option<String>,
        scan_dirs: Option<Vec<ScanDir>>,
    ) -> Result<Settings, CoreError> {
        if let Some(bin) = krkr_bin {
            self.data.settings.krkr_bin = bin.trim().to_string();
        }
        if let Some(dirs) = scan_dirs {
            let mut cleaned: Vec<ScanDir> = Vec::new();
            for mut dir in dirs {
                dir.path = dir.path.trim().to_string();
                if dir.path.is_empty() {
                    continue;
                }
                dir.depth = dir.depth.clamp(1, MAX_SCAN_DEPTH);
                if let Some(existing) = cleaned.iter_mut().find(|d| d.path == dir.path) {
                    existing.depth = dir.depth;
                } else {
                    cleaned.push(dir);
                }
            }
            self.data.settings.scan_dirs = cleaned;
        }
        self.save()?;
        Ok(self.data.settings.clone())
    }

}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_arch = "wasm32")]
    let _ = dir;
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue; // skips symlinks as well, avoiding cycles
            }
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with('.')
                    || name.eq_ignore_ascii_case("$RECYCLE.BIN")
                    || name.eq_ignore_ascii_case("System Volume Information")
                {
                    continue;
                }
            }
            out.push(path);
        }
    }
    out.sort();
    out
}
