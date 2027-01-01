use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const KRKR_ENGINE_ID: &str = "krkr";

/// 11-byte XP3 archive signature (`XP3\r\n \n\x1a\x8b\x67\x01`).
pub const XP3_MAGIC: &[u8; 11] = b"XP3\r\n \n\x1a\x8b\x67\x01";

pub const MAX_SCAN_DEPTH: u32 = 6;
/// Upper bound on directories inspected per scan, so pointing at a drive root
/// cannot stall the launcher.
pub const SCAN_DIR_LIMIT: u32 = 2000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DetectedGame {
    pub engine: String,
    pub title: String,
    /// Path handed to the engine on launch.
    pub launch_target: PathBuf,
    /// Folder containing the game.
    pub install_dir: PathBuf,
}

/// Per-engine detector. Adding a new engine is registering one more
/// implementation with [`EngineRegistry::register`]; UI and storage stay
/// untouched.
pub trait EngineDetector: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    /// Return the launch target when `dir` is a game folder of this engine.
    fn probe_dir(&self, dir: &Path) -> Option<PathBuf>;
    /// Return the launch target when `file` is a standalone game archive.
    fn probe_file(&self, file: &Path) -> Option<PathBuf>;
}

pub struct EngineRegistry {
    detectors: Vec<Box<dyn EngineDetector>>,
}

impl EngineRegistry {
    pub fn empty() -> Self {
        Self {
            detectors: Vec::new(),
        }
    }

    /// Registry with the engines this build supports.
    pub fn with_builtin() -> Self {
        let mut registry = Self::empty();
        registry.register(Box::new(KrkrDetector));
        registry
    }

    pub fn register(&mut self, detector: Box<dyn EngineDetector>) {
        self.detectors.push(detector);
    }

    pub fn detector(&self, id: &str) -> Option<&dyn EngineDetector> {
        self.detectors
            .iter()
            .find(|d| d.id() == id)
            .map(|d| d.as_ref())
    }

    pub fn engines(&self) -> Vec<EngineInfo> {
        self.detectors
            .iter()
            .map(|d| EngineInfo {
                id: d.id().to_string(),
                name: d.display_name().to_string(),
            })
            .collect()
    }

    pub fn detect_dir(&self, dir: &Path) -> Option<DetectedGame> {
        for detector in &self.detectors {
            if let Some(target) = detector.probe_dir(dir) {
                // A folder game is named after its folder (the picked archive
                // may be an arbitrary *.xp3 like main.xp3 / 启动游戏.xp3).
                let folder = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty());
                return Some(DetectedGame {
                    engine: detector.id().to_string(),
                    title: folder.unwrap_or_else(|| title_for_target(&target)),
                    launch_target: target,
                    install_dir: dir.to_path_buf(),
                });
            }
        }
        None
    }

    pub fn detect_file(&self, file: &Path) -> Option<DetectedGame> {
        for detector in &self.detectors {
            if let Some(target) = detector.probe_file(file) {
                let install_dir = target
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| file.to_path_buf());
                return Some(DetectedGame {
                    engine: detector.id().to_string(),
                    title: title_for_target(&target),
                    launch_target: target,
                    install_dir,
                });
            }
        }
        None
    }

    pub fn detect_path(&self, path: &Path) -> Option<DetectedGame> {
        let meta = std::fs::metadata(path).ok()?;
        if meta.is_file() {
            self.detect_file(path)
        } else if meta.is_dir() {
            self.detect_dir(path)
        } else {
            None
        }
    }
}

/// Kirikiri / Kirilume (krkr): XP3 archives and unpacked KAG projects (`startup.tjs`).
pub struct KrkrDetector;

impl EngineDetector for KrkrDetector {
    fn id(&self) -> &'static str {
        KRKR_ENGINE_ID
    }

    fn display_name(&self) -> &'static str {
        "krkr (XP3 / TJS)"
    }

    fn probe_dir(&self, dir: &Path) -> Option<PathBuf> {
        let mut archives: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() && has_ext_ci(&p, "xp3") && is_xp3_file(&p) {
                    archives.push(p);
                }
            }
        }
        archives.sort();
        // The main archive is not always named data.xp3 (main.xp3, 启动游戏.xp3,
        // game.xp3, ...): prefer the archive that actually holds startup.tjs
        // (data.xp3 wins ties), never pick a patch overlay (patch.xp3 /
        // patch2.xp3 / ...): those may also replace startup.tjs yet are not
        // bootable on their own.
        let main = archives
            .iter()
            .find(|a| is_data_xp3(a) && super::xp3::xp3_contains_entry(a, "startup.tjs"))
            .or_else(|| {
                archives.iter().find(|a| {
                    !is_patch_archive(a) && super::xp3::xp3_contains_entry(a, "startup.tjs")
                })
            });
        if let Some(main) = main {
            return Some(main.clone());
        }
        if dir.join("startup.tjs").is_file() {
            return Some(dir.to_path_buf());
        }
        // Archives not named *.xp3: a Win32 image ("MZ") with an appended XP3
        // archive can be the game data itself (e.g. `xp3enc.dll`); accept the
        // first file that actually boots (contains startup.tjs).
        let mut others: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() && !has_ext_ci(&p, "xp3") {
                    others.push(p);
                }
            }
        }
        others.sort();
        if let Some(found) = others
            .iter()
            .find(|p| super::xp3::xp3_contains_entry(p, "startup.tjs"))
        {
            return Some(found.clone());
        }
        archives
            .iter()
            .find(|a| !is_patch_archive(a))
            .cloned()
            .or_else(|| archives.into_iter().next())
    }

    fn probe_file(&self, file: &Path) -> Option<PathBuf> {
        // Standalone archives: any file that can actually boot (contains
        // startup.tjs), regardless of extension (e.g. xp3enc.dll); patch
        // overlays and resource archives are rejected.
        if is_xp3_file(file)
            && !is_patch_archive(file)
            && super::xp3::xp3_contains_entry(file, "startup.tjs")
        {
            Some(file.to_path_buf())
        } else {
            None
        }
    }
}

/// True when `path` is an XP3 archive: either it starts with the XP3
/// signature, or it is a Win32 image ("MZ") with an XP3 archive appended
/// (searched at 16-byte aligned offsets, e.g. `xp3enc.dll`).
pub fn is_xp3_file(path: &Path) -> bool {
    super::xp3::xp3_archive_offset(path).is_some()
}

fn is_data_xp3(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("data"))
        .unwrap_or(false)
}

pub fn has_ext_ci(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(ext))
        .unwrap_or(false)
}

/// Kirikiroid2-style overlay archives (`patch.xp3`, `patch2.xp3`, `lllpatch.xp3`).
pub fn is_patch_archive(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase().contains("patch"))
        .unwrap_or(false)
}

/// Canonicalize to dedupe, dropping the `\\?\` verbatim prefix on Windows so
/// paths stay readable in the UI.
pub fn normalize_path(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim(canonical)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
            if drive {
                return PathBuf::from(rest.to_string());
            }
        }
    }
    path
}

/// `data.xp3` lives inside the game folder, so the folder name is the better
/// title; standalone archives use their file stem.
pub fn title_for_target(target: &Path) -> String {
    if target.is_dir() {
        return dir_name(target);
    }
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_generic_main_stem(&stem) {
        if let Some(parent) = target.parent() {
            let name = dir_name(parent);
            if !name.is_empty() {
                return name;
            }
        }
    }
    if stem.is_empty() {
        target
            .parent()
            .map(dir_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| target.to_string_lossy().into_owned())
    } else {
        stem
    }
}

/// Main archives with generic names (data.xp3, 启动游戏.xp3, start.xp3, ...):
/// the containing folder is the better title for those.
fn is_generic_main_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "data" | "start" | "startup")
        || matches!(stem, "启动游戏" | "开始游戏" | "主程序")
}

fn dir_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
