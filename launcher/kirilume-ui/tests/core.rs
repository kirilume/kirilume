use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kirilume_ui::core::{LauncherCore, ScanDir, SCAN_DIR_LIMIT, XP3_MAGIC};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "launcher-core-test-{}-{}-{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_xp3(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = XP3_MAGIC.to_vec();
    bytes.extend_from_slice(b"fake-xp3-payload");
    fs::write(path, bytes).unwrap();
}

fn write_file(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn open_core(root: &Path) -> LauncherCore {
    LauncherCore::open(root.join("launcher.json"), root.join("covers")).unwrap()
}

#[test]
fn detects_xp3_dir_archive_and_loose_project() {
    let tmp = TempDir::new("detect");
    let root = tmp.path();

    // Folder with data.xp3 (XP3 magic).
    let packed = root.join("PackedGame");
    write_xp3(&packed.join("data.xp3"));
    // Folder with startup.tjs only.
    let loose = root.join("LooseGame");
    write_file(&loose.join("startup.tjs"), b"// tjs");
    // Folder with a bogus data.xp3 (not XP3 magic) and no other markers.
    let bogus = root.join("Bogus");
    write_file(&bogus.join("data.xp3"), b"not an archive");
    // Standalone archive (holds startup.tjs, so it can boot on its own).
    let standalone = root.join("loose.xp3");
    write_xp3_with_entries(&standalone, &["startup.tjs"], false);

    let mut core = open_core(root);

    let report = core.scan_directory(&packed, 1, 100).unwrap();
    assert_eq!(report.added.len(), 1);
    let game = &report.added[0];
    assert_eq!(game.title, "PackedGame");
    assert_eq!(game.engine, "krkr");
    assert!(game.path.ends_with("data.xp3"));

    let report = core.scan_directory(&loose, 1, 101).unwrap();
    assert_eq!(report.added.len(), 1);
    assert_eq!(report.added[0].title, "LooseGame");
    assert!(report.added[0].path.ends_with("LooseGame"));

    let report = core.scan_directory(&bogus, 1, 102).unwrap();
    assert!(report.added.is_empty());

    let report = core.scan_directory(&standalone, 1, 103).unwrap();
    assert_eq!(report.added.len(), 1);
    assert_eq!(report.added[0].title, "loose");

    // Re-scanning an existing game is skipped, not duplicated.
    let report = core.scan_directory(&packed, 1, 104).unwrap();
    assert!(report.added.is_empty());
    assert_eq!(report.skipped, 1);
    assert_eq!(core.list_games().len(), 3);
}

#[test]
fn depth_controls_descent_and_game_dirs_stop_recursion() {
    let tmp = TempDir::new("depth");
    let root = tmp.path();

    // root/Collection/Nested/GameA/data.xp3
    write_xp3(&root.join("Collection").join("Nested").join("GameA").join("data.xp3"));
    // root/GameB/data.xp3 — direct child game; should never be descended into.
    write_xp3(&root.join("GameB").join("data.xp3"));
    write_file(&root.join("GameB").join("inner").join("startup.tjs"), b"// nested inside a game, must be ignored");

    let mut core = open_core(root);

    // depth 1: direct children only → GameB found, GameA not reached.
    let report = core.scan_directory(root, 1, 10).unwrap();
    let titles: Vec<&str> = report.added.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, vec!["GameB"]);

    // depth 2 still cannot reach Collection/Nested/GameA (Collection is not a game,
    // Nested is inspected at level 1, GameA is level 2 → needs depth 3).
    let report = core.scan_directory(root, 2, 11).unwrap();
    assert!(report.added.is_empty());
    assert_eq!(report.skipped, 1);

    // depth 3 reaches it.
    let report = core.scan_directory(root, 3, 12).unwrap();
    let titles: Vec<&str> = report.added.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, vec!["GameA"]);
    assert_eq!(core.list_games().len(), 2);
}

#[test]
fn scan_stops_at_directory_limit() {
    let tmp = TempDir::new("limit");
    let root = tmp.path();
    // More empty directories than the fuse allows.
    for i in 0..(SCAN_DIR_LIMIT + 25) {
        fs::create_dir_all(root.join(format!("d{:04}", i))).unwrap();
    }
    let mut core = open_core(root);
    let report = core.scan_directory(root, 1, 5).unwrap();
    assert!(report.limit_hit);
    assert!(report.scanned_dirs <= SCAN_DIR_LIMIT);
}

#[test]
fn sessions_track_playtime_and_history() {
    let tmp = TempDir::new("sessions");
    let root = tmp.path();
    write_xp3(&root.join("Game/data.xp3"));
    let mut core = open_core(root);
    let report = core.scan_directory(&root.join("Game"), 1, 1_000).unwrap();
    let game_id = report.added[0].id;

    let s1 = core.begin_session(game_id, 2_000).unwrap();
    let ended1 = core.end_session(s1.id, Some(0), 2_000 + 90).unwrap();
    assert_eq!(ended1.duration_seconds, 90);

    let s2 = core.begin_session(game_id, 3_000).unwrap();
    let ended2 = core.end_session(s2.id, Some(3), 3_000 + 30).unwrap();
    assert_eq!(ended2.duration_seconds, 30);

    let game = core.game(game_id).unwrap();
    assert_eq!(game.total_play_seconds, 120);
    assert_eq!(game.play_count, 2);
    assert_eq!(game.last_played_at, Some(3_000));

    let history = core.history(10);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].session_id, s2.id);
    assert_eq!(history[0].exit_code, Some(3));
    assert_eq!(history[0].duration_seconds, Some(30));
    assert_eq!(history[1].title, "Game");

    let stats = core.stats(3_100);
    assert_eq!(stats.total_games, 1);
    assert_eq!(stats.total_play_seconds, 120);
    assert_eq!(stats.total_sessions, 2);
    assert_eq!(stats.last_7d_seconds, 120);
    assert_eq!(stats.top_games.len(), 1);
}

#[test]
fn dangling_session_is_reaped_on_reopen() {
    let tmp = TempDir::new("reap");
    let root = tmp.path();
    write_xp3(&root.join("Game/data.xp3"));
    {
        let mut core = open_core(root);
        let report = core.scan_directory(&root.join("Game"), 1, 100).unwrap();
        let game_id = report.added[0].id;
        core.begin_session(game_id, 500).unwrap();
        // Simulate crash: drop without ending the session.
    }
    let core = open_core(root);
    let history = core.history(10);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].ended_at, Some(500));
    assert_eq!(history[0].duration_seconds, Some(0));
    assert_eq!(history[0].exit_code, None);
}

#[test]
fn update_settings_and_library_persist_across_reopen() {
    let tmp = TempDir::new("persist");
    let root = tmp.path();
    write_xp3(&root.join("Game/data.xp3"));
    let game_id;
    {
        let mut core = open_core(root);
        let report = core.scan_directory(&root.join("Game"), 1, 100).unwrap();
        game_id = report.added[0].id;
        core.update_game(game_id, Some("新标题".into()), Some(vec!["悬疑".into(), " 悬疑 ".into(), "".into()]), Some("krkr".into()))
            .unwrap();
        assert!(core.update_game(game_id, None, None, Some("nope".into())).is_err());
        core.update_settings(
            Some(" C:/tools/kirilume.exe ".into()),
            Some(vec![
                ScanDir { path: root.to_string_lossy().into_owned(), depth: 99 },
                ScanDir { path: "  ".into(), depth: 1 },
            ]),
        )
        .unwrap();
    }
    let core = open_core(root);
    let game = core.game(game_id).unwrap();
    assert_eq!(game.title, "新标题");
    assert_eq!(game.tags, vec!["悬疑".to_string()]);
    assert_eq!(game.engine_override.as_deref(), Some("krkr"));
    let settings = core.settings();
    assert_eq!(settings.krkr_bin, "C:/tools/kirilume.exe");
    assert_eq!(settings.scan_dirs.len(), 1);
    assert_eq!(settings.scan_dirs[0].depth, 6);
}

#[test]
fn covers_are_copied_into_managed_dir_and_removed_with_game() {
    let tmp = TempDir::new("covers");
    let root = tmp.path();
    write_xp3(&root.join("Game/data.xp3"));
    let src_png = root.join("my cover.PNG");
    write_file(&src_png, b"png-bytes");
    let src_txt = root.join("bad.txt");
    write_file(&src_txt, b"nope");

    let mut core = open_core(root);
    let report = core.scan_directory(&root.join("Game"), 1, 100).unwrap();
    let game_id = report.added[0].id;

    assert!(core.set_cover(game_id, &src_txt).is_err());
    let game = core.set_cover(game_id, &src_png).unwrap();
    let cover_path = game.cover_path.clone().unwrap();
    let cover = PathBuf::from(&cover_path);
    assert!(cover.starts_with(root.join("covers")));
    assert!(cover.exists());
    assert_eq!(fs::read(&cover).unwrap(), b"png-bytes");

    let game = core.clear_cover(game_id).unwrap();
    assert!(game.cover_path.is_none());
    assert!(!cover.exists());

    let game = core.set_cover(game_id, &src_png).unwrap();
    let cover = PathBuf::from(game.cover_path.unwrap());
    assert!(cover.exists());
    core.remove_game(game_id).unwrap();
    assert!(!cover.exists());
    assert!(core.list_games().is_empty());
    assert!(core.history(10).is_empty());

    // Original source file is untouched.
    assert!(src_png.exists());
}

fn xp3_entry_chunk(name: &str) -> Vec<u8> {
    let name_units: Vec<u16> = name.encode_utf16().collect();
    let mut info = Vec::new();
    info.extend_from_slice(&0u32.to_le_bytes()); // flags
    info.extend_from_slice(&0u64.to_le_bytes()); // org size
    info.extend_from_slice(&0u64.to_le_bytes()); // arc size
    info.extend_from_slice(&(name_units.len() as u16).to_le_bytes());
    for unit in &name_units {
        info.extend_from_slice(&unit.to_le_bytes());
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(b"info");
    payload.extend_from_slice(&(info.len() as u64).to_le_bytes());
    payload.extend_from_slice(&info);
    payload.extend_from_slice(b"segm");
    payload.extend_from_slice(&0u64.to_le_bytes());
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"File");
    chunk.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    chunk.extend_from_slice(&payload);
    chunk
}

/// Write a structurally valid (index-only) XP3 archive whose entry names are
/// `entries`; `compressed_index` selects method 1 (zlib) instead of raw.
fn write_xp3_with_entries(path: &Path, entries: &[&str], compressed_index: bool) {
    let mut index_data = Vec::new();
    for entry in entries {
        index_data.extend_from_slice(&xp3_entry_chunk(entry));
    }
    let mut out = XP3_MAGIC.to_vec();
    let ofs_pos = out.len();
    out.extend_from_slice(&0u64.to_le_bytes()); // index offset placeholder
    let index_ofs = out.len() as u64;
    if compressed_index {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&index_data).unwrap();
        let comp = enc.finish().unwrap();
        out.push(1u8); // method 1, no continuation
        out.extend_from_slice(&(comp.len() as u64).to_le_bytes());
        out.extend_from_slice(&(index_data.len() as u64).to_le_bytes());
        out.extend_from_slice(&comp);
    } else {
        out.push(0u8); // method 0, no continuation
        out.extend_from_slice(&(index_data.len() as u64).to_le_bytes());
        out.extend_from_slice(&index_data);
    }
    out[ofs_pos..ofs_pos + 8].copy_from_slice(&index_ofs.to_le_bytes());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, out).unwrap();
}

#[test]
fn detects_main_archive_containing_startup_when_not_named_data_xp3() {
    use kirilume_ui::core::xp3::xp3_contains_entry;
    let tmp = TempDir::new("xp3index");
    let root = tmp.path();

    // Game A: main archive is "main.xp3" (raw index), auxiliary archives sort first;
    // a patch overlay also replaces startup.tjs but must not be picked.
    let game_a = root.join("GameA");
    write_xp3_with_entries(&game_a.join("bgimage.xp3"), &["bgimage.png"], false);
    write_xp3_with_entries(&game_a.join("main.xp3"), &["first.ks", "scenario.xp3"], true);
    write_xp3_with_entries(&game_a.join("patch.xp3"), &["startup.tjs"], false);
    write_xp3_with_entries(&game_a.join("zz_start.xp3"), &["Startup.TJS"], false);
    // Game B: startup only inside a zlib-compressed index named with CJK.
    let game_b = root.join("GameB");
    write_xp3_with_entries(&game_b.join("patch2.xp3"), &["startup.tjs"], false);
    write_xp3_with_entries(&game_b.join("启动游戏.xp3"), &["startup.tjs", "first.ks"], true);
    write_xp3_with_entries(&game_b.join("main.xp3"), &["noop.ks"], false);

    assert!(xp3_contains_entry(&game_a.join("zz_start.xp3"), "startup.tjs"));
    assert!(!xp3_contains_entry(&game_a.join("main.xp3"), "startup.tjs"));
    assert!(xp3_contains_entry(&game_b.join("启动游戏.xp3"), "startup.tjs"));
    // Garbage archives stay harmless.
    assert!(!xp3_contains_entry(&game_a.join("nope.xp3"), "startup.tjs"));
    let bad = game_a.join("bad.xp3");
    write_file(&bad, b"XP3\r\n \n\x1a\x8bg\x01 truncated-index");
    assert!(!xp3_contains_entry(&bad, "startup.tjs"));

    let mut core = open_core(root);
    let report = core.scan_directory(&game_a, 1, 10).unwrap();
    assert_eq!(report.added.len(), 1);
    assert!(report.added[0].path.ends_with("zz_start.xp3"), "{}", report.added[0].path);
    assert_eq!(report.added[0].title, "GameA");
    let report = core.scan_directory(&game_b, 1, 11).unwrap();
    assert_eq!(report.added.len(), 1);
    assert!(report.added[0].path.ends_with("启动游戏.xp3"), "{}", report.added[0].path);
    assert_eq!(report.added[0].title, "GameB");
}

#[test]
fn standalone_non_data_xp3_can_be_added_as_launch_target() {
    let tmp = TempDir::new("standalone-xp3");
    let root = tmp.path();
    // Picked archive whose real name is not data.xp3 (e.g. 启动游戏.xp3):
    // detection goes by the startup.tjs entry, not the file name.
    let game_dir = root.join("PickedGame");
    let main = game_dir.join("启动游戏.xp3");
    write_xp3_with_entries(&main, &["startup.tjs", "first.ks"], true);
    let hollow = game_dir.join("bgimage.xp3");
    write_xp3_with_entries(&hollow, &["bg.png"], false);
    let patch = game_dir.join("patch.xp3");
    write_xp3_with_entries(&patch, &["startup.tjs"], false);

    let mut core = open_core(root);
    let report = core.scan_directory(&main, 1, 10).unwrap();
    assert_eq!(report.added.len(), 1);
    let game = &report.added[0];
    assert!(game.path.ends_with("启动游戏.xp3"), "{}", game.path);
    assert_eq!(game.title, "PickedGame");

    // Resource archives and patch overlays are not accepted as standalone games.
    let mut other = open_core(&root.join("other"));
    assert!(other.scan_directory(&hollow, 1, 11).unwrap().added.is_empty());
    assert!(other.scan_directory(&patch, 1, 12).unwrap().added.is_empty());

    // A stub data.xp3 without startup.tjs does not shadow the real main archive.
    let stub = root.join("StubData");
    write_xp3_with_entries(&stub.join("data.xp3"), &["bg.png"], false);
    write_xp3_with_entries(&stub.join("启动游戏.xp3"), &["startup.tjs"], false);
    let report = core.scan_directory(&stub, 1, 13).unwrap();
    assert_eq!(report.added.len(), 1);
    assert!(report.added[0].path.ends_with("启动游戏.xp3"), "{}", report.added[0].path);
    assert_eq!(report.added[0].title, "StubData");
}

#[test]
fn manual_launch_target_override() {
    let tmp = TempDir::new("target");
    let root = tmp.path();
    let game_dir = root.join("SomeGame");
    write_xp3_with_entries(&game_dir.join("data.xp3"), &["startup.tjs"], false);
    write_xp3_with_entries(&game_dir.join("启动游戏.xp3"), &["startup.tjs"], false);
    write_xp3_with_entries(&game_dir.join("patch.xp3"), &["startup.tjs"], false);
    write_xp3_with_entries(&game_dir.join("hollow.xp3"), &["bg.png"], false);

    let mut core = open_core(root);
    let report = core.scan_directory(&game_dir, 1, 10).unwrap();
    let game = report.added[0].clone();
    assert!(game.path.ends_with("data.xp3"));

    // Override to another archive in the game folder.
    let other = game_dir.join("启动游戏.xp3");
    let updated = core.set_launch_target(game.id, &other).unwrap();
    assert!(updated.path.ends_with("启动游戏.xp3"));
    assert!(updated.install_dir.ends_with("SomeGame"));
    assert_eq!(updated.title, "SomeGame");
    assert_eq!(updated.engine, "krkr");

    // Patch overlays and archives without startup.tjs are rejected.
    assert!(core.set_launch_target(game.id, &game_dir.join("patch.xp3")).is_err());
    assert!(core.set_launch_target(game.id, &game_dir.join("hollow.xp3")).is_err());

    // Non-game files are rejected and leave the entry untouched.
    let junk = root.join("junk.txt");
    write_file(&junk, b"hello");
    assert!(core.set_launch_target(game.id, &junk).is_err());
    assert!(core.set_launch_target(game.id, &root.join("missing.xp3")).is_err());
    assert!(core.game(game.id).unwrap().path.ends_with("启动游戏.xp3"));
}
