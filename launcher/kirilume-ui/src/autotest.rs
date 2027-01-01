//! Android device batch self-test.
//!
//! When `/sdcard/kirilume-autotest/manifest.json` exists at startup the
//! launcher skips its UI and runs every game listed in the manifest through
//! the same embedded engine path as the real launcher (`engine::spawn`),
//! headless: canvas frames are saved as PNGs, engine output is redirected to
//! per-game log files and a summary is written to `results.json`.
//! Normal launches never have that file and are unaffected.
//!
//! The batch is crash-resilient: results are written after every game and a
//! `progress.json` marker is present while a game is running. If the process
//! dies (native crash / watchdog kill) the next launch records that game as
//! `crashed` and continues with the next one (`resume` defaults to true).
#![cfg(target_os = "android")]

use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::core::EngineRegistry;
use crate::engine::{self, EngineCommand, HostUiAnswer, HostUiRequest};

const MANIFEST_DIR: &str = "/sdcard/kirilume-autotest";

/// Log lines that indicate a script / startup failure (reported per game).
const LOG_ERROR_PATTERNS: &[&str] = &[
    "uncaught script exception",
    "startup failed",
    "startup_patch_fail",
    "exceptionHandler failed",
    "panicked at",
    "thread '",
    "not implemented",
    "unimplemented",
    "cannot read",
    "failed to",
];

/// Log lines that make an otherwise booted game fail the verdict.
const LOG_FATAL_PATTERNS: &[&str] = &[
    "uncaught script exception",
    "startup failed",
    "startup_patch_fail",
    "exceptionHandler failed",
    "panicked at",
];

/// Modal dialog texts that indicate a script / engine error dialog.
const MODAL_ERROR_PATTERNS: &[&str] = &[
    "致命的なエラー",
    "エラーが発生しました",
    "does not exist",
    "not found",
    "not callable",
    "no native state",
    "read-only",
    "call depth exceeded",
    "not implemented",
    "unimplemented",
    "could not",
    "cannot open",
    "cannot read",
    "failed to",
    "起動できません",
    "エラー",
];

#[derive(Deserialize, Clone)]
#[serde(default)]
struct Manifest {
    /// Result directory (default `/sdcard/kirilume-autotest`).
    out_dir: String,
    /// Max time to wait for the first rendered frame (boot + startup).
    boot_timeout_ms: u64,
    /// How long to keep the game running after the first frame.
    run_ms: u64,
    /// Extra time allowed past `run_ms` while every captured shot is still
    /// blank (slow logo intros / data loading before the first real screen).
    blank_grace_ms: u64,
    /// Times (ms after the first frame) at which to save a screenshot.
    shots_ms: Vec<u64>,
    /// How long to wait for the engine to stop after requesting Stop.
    stop_timeout_ms: u64,
    /// Auto-answer host UI dialogs (first button / default input / dismiss menu).
    answer_modals: bool,
    /// Skip games that already have a result in `results.json`.
    resume: bool,
    /// Auto-advance the game flow: inject a click + Enter every N ms after
    /// the first frame (0 = disabled). Used to reach actual dialogue screens
    /// past title/movie intros.
    tap_interval_ms: u64,
    /// Optional TJS method names to trace (`KRKR_RS_TRACE_METHODS`).
    trace_methods: Vec<String>,
    /// Optional TJS function names to trace (`KRKR_RS_TRACE_TJSFUNC`).
    trace_funcs: Vec<String>,
    /// Game folders (or archives) to run, in order.
    games: Vec<String>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            out_dir: MANIFEST_DIR.to_string(),
            boot_timeout_ms: 30_000,
            run_ms: 5_000,
            blank_grace_ms: 12_000,
            shots_ms: vec![1_500, 4_200],
            stop_timeout_ms: 8_000,
            answer_modals: true,
            resume: true,
            tap_interval_ms: 0,
            trace_methods: Vec::new(),
            trace_funcs: Vec::new(),
            games: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct ShotStat {
    file: String,
    w: u32,
    h: u32,
    /// Percentage of pixels that differ noticeably from the top-left pixel.
    nonuniform_pct: f32,
    /// Mean luma (0..255).
    mean_luma: f32,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct GameResult {
    index: usize,
    entry: String,
    name: String,
    title: Option<String>,
    target: Option<String>,
    status: String,
    verdict: String,
    reasons: Vec<String>,
    first_frame_ms: Option<u64>,
    frames: u64,
    modals: Vec<String>,
    shots: Vec<String>,
    shot_stats: Vec<ShotStat>,
    error: Option<String>,
    log_flags: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Progress {
    index: usize,
    entry: String,
    started: i64,
}

/// Redirect stdout/stderr (fd 1/2) of the process to a log file while alive.
struct LogRedirect {
    saved1: i32,
    saved2: i32,
}

impl LogRedirect {
    fn open(path: &Path) -> Option<Self> {
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: plain libc fd handling on valid paths/fds.
        unsafe {
            let fd = libc::open(
                c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o644,
            );
            if fd < 0 {
                return None;
            }
            let saved1 = libc::dup(1);
            let saved2 = libc::dup(2);
            libc::dup2(fd, 1);
            libc::dup2(fd, 2);
            libc::close(fd);
            Some(Self { saved1, saved2 })
        }
    }
}

impl Drop for LogRedirect {
    fn drop(&mut self) {
        // SAFETY: restore the original fds and close the duplicates.
        unsafe {
            libc::dup2(self.saved1, 1);
            libc::dup2(self.saved2, 2);
            libc::close(self.saved1);
            libc::close(self.saved2);
        }
    }
}

fn write_text_atomic(path: &Path, text: &str) {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) {
    if let Ok(json) = serde_json::to_string_pretty(value) {
        write_text_atomic(path, &json);
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Analyze and save one RGBA frame. Returns the stats (or `None` when the
/// frame could not be saved).
fn save_png_stat(path: &Path, file: &str, w: u32, h: u32, px: &[u8]) -> Option<ShotStat> {
    if w == 0 || h == 0 || px.len() != (w as usize) * (h as usize) * 4 {
        return None;
    }
    let img = image::RgbaImage::from_raw(w, h, px.to_vec())?;
    if img.save(path).is_err() {
        return None;
    }
    let (r0, g0, b0) = (px[0] as i32, px[1] as i32, px[2] as i32);
    let mut diff = 0u64;
    let mut luma_sum = 0u64;
    let n = (w as u64) * (h as u64);
    let step = if n > 400_000 { (n / 400_000).max(1) } else { 1 };
    let mut sampled = 0u64;
    let mut i = 0usize;
    while i < px.len() {
        let (r, g, b) = (px[i] as i32, px[i + 1] as i32, px[i + 2] as i32);
        if (r - r0).abs() > 12 || (g - g0).abs() > 12 || (b - b0).abs() > 12 {
            diff += 1;
        }
        luma_sum += ((r * 299 + g * 587 + b * 114) / 1000) as u64;
        sampled += 1;
        i += 4 * step as usize;
    }
    let nonuniform_pct = if sampled > 0 {
        (diff as f64) * 100.0 / (sampled as f64)
    } else {
        0.0
    } as f32;
    let mean_luma = if sampled > 0 {
        (luma_sum as f64 / sampled as f64) as f32
    } else {
        0.0
    };
    Some(ShotStat {
        file: file.to_string(),
        w,
        h,
        nonuniform_pct,
        mean_luma,
    })
}

fn scan_log_flags(path: &Path) -> Vec<String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut flags = Vec::new();
    for pat in LOG_ERROR_PATTERNS {
        if text.contains(pat) {
            flags.push((*pat).to_string());
        }
    }
    flags
}

fn modal_is_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    MODAL_ERROR_PATTERNS
        .iter()
        .any(|p| lower.contains(&p.to_lowercase()))
}

/// Answer the pending host UI request (if any) and describe it.
fn handle_modal(bridge: &engine::Bridge, r: &mut GameResult) -> bool {
    let Some((_id, req)) = bridge.pending_request() else {
        return false;
    };
    match &req {
        HostUiRequest::Message {
            caption,
            text,
            buttons,
        } => {
            let t: String = text.chars().take(240).collect();
            let err = modal_is_error(text) || modal_is_error(caption);
            r.modals.push(format!(
                "{}message caption={:?} text={:?} buttons={:?}",
                if err { "ERROR " } else { "" },
                caption,
                t,
                buttons
            ));
            if err {
                r.reasons.push(format!(
                    "error_modal: {}",
                    text.chars()
                        .take(100)
                        .collect::<String>()
                        .replace('\n', " ")
                ));
            }
            bridge.answer(HostUiAnswer::Index(0));
        }
        HostUiRequest::Input {
            caption,
            prompt,
            initial,
        } => {
            r.modals.push(format!(
                "input caption={:?} prompt={:?} initial={:?}",
                caption, prompt, initial
            ));
            bridge.answer(HostUiAnswer::Input(Some(initial.clone())));
        }
        HostUiRequest::Menu { items } => {
            r.modals.push(format!("menu items={}", items.len()));
            bridge.answer(HostUiAnswer::Item(None));
        }
    }
    true
}

fn blank_reason(st: &ShotStat) -> Option<String> {
    if st.nonuniform_pct < 0.5 {
        Some(format!("blank_screen({:.2}% distinct)", st.nonuniform_pct))
    } else {
        None
    }
}

fn run_one(
    idx: usize,
    entry: &str,
    m: &Manifest,
    out: &Path,
    registry: &EngineRegistry,
) -> GameResult {
    let name = Path::new(entry)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut r = GameResult {
        index: idx,
        entry: entry.to_string(),
        name,
        ..Default::default()
    };
    let path = Path::new(entry);
    let det = if path.is_dir() {
        registry.detect_dir(path)
    } else {
        registry.detect_file(path)
    };
    let Some(det) = det else {
        r.status = "undetected".to_string();
        r.verdict = "fail".to_string();
        r.reasons.push("undetected".to_string());
        return r;
    };
    r.target = Some(det.launch_target.to_string_lossy().into_owned());
    r.title = Some(det.title.clone());
    let target = det.launch_target.to_string_lossy().into_owned();

    let log_path = out.join("logs").join(format!("{:02}.log", idx));
    let log_guard = LogRedirect::open(&log_path);
    println!("### [{}] {} -> {}", idx, entry, target);
    let _ = std::io::stdout().flush();

    let spawn_at = Instant::now();
    let ctx = egui::Context::default();
    let mut status = "ok";
    let mut final_exit: Option<Result<(), String>> = None;
    let session = match engine::spawn(ctx, target.clone()) {
        Ok(session) => session,
        Err(e) => {
            r.status = "spawn_failed".to_string();
            r.error = Some(e);
            drop(log_guard);
            r.verdict = "fail".to_string();
            r.reasons.push("spawn_failed".to_string());
            return r;
        }
    };
    let mut first_frame_at: Option<Instant> = None;
    let mut last_frame: Option<(u32, u32, Vec<u8>)> = None;
    let mut shots_done = vec![false; m.shots_ms.len()];
    let mut broke_by_exit = false;
    let mut next_tap = Instant::now();
    let mut tap_count = 0u64;

    loop {
        if let Some(f) = session.bridge.take_frame() {
            r.frames += 1;
            if first_frame_at.is_none() {
                first_frame_at = Some(Instant::now());
            }
            last_frame = Some(f);
        }
        if m.answer_modals {
            let mut guard = 0;
            while handle_modal(&session.bridge, &mut r) {
                guard += 1;
                std::thread::sleep(Duration::from_millis(20));
                if guard > 32 {
                    break;
                }
            }
        }
        match session.exit_rx.try_recv() {
            Ok(res) => {
                final_exit = Some(res);
                broke_by_exit = true;
                break;
            }
            Err(TryRecvError::Disconnected) => {
                final_exit = Some(Err("engine thread disconnected".to_string()));
                broke_by_exit = true;
                break;
            }
            Err(TryRecvError::Empty) => {}
        }
        let now = Instant::now();
        if let Some(t0) = first_frame_at {
            let el = now.duration_since(t0).as_millis() as u64;
            for (i, at) in m.shots_ms.iter().enumerate() {
                if !shots_done[i] && el >= *at {
                    if let Some((w, h, px)) = &last_frame {
                        let fname = format!("{:02}_{}.png", idx, (b'a' + i as u8) as char);
                        if let Some(st) =
                            save_png_stat(&out.join("shots").join(&fname), &fname, *w, *h, px)
                        {
                            r.shots.push(fname);
                            r.shot_stats.push(st);
                        }
                    }
                    shots_done[i] = true;
                }
            }
            if m.tap_interval_ms > 0 && now >= next_tap {
                next_tap = now + Duration::from_millis(m.tap_interval_ms);
                tap_count += 1;
                // Alternate center and lower-right taps: many games place
                // "Skip" / "Start" at the corner, others advance on any click.
                let (fx, fy) = match (tap_count - 1) % 4 {
                    0 => (0.85, 0.28),
                    1 => (0.5, 0.55),
                    2 => (0.85, 0.62),
                    _ => (0.82, 0.88),
                };
                let (w, h) = last_frame
                    .as_ref()
                    .map(|(w, h, _)| (*w as i64, *h as i64))
                    .unwrap_or((1280, 720));
                let x = (w as f32 * fx) as i64;
                let y = (h as f32 * fy) as i64;
                session.send(engine::EngineCommand::PointerMove(x, y));
                session.send(engine::EngineCommand::PointerButton(0, true, true));
                session.send(engine::EngineCommand::PointerButton(0, false, true));
                session.send(engine::EngineCommand::KeyDown(13, false));
                session.send(engine::EngineCommand::KeyUp(13));
                session.send(engine::EngineCommand::KeyPress(13));
            }
            if el >= m.run_ms {
                let any_nonblank = r
                    .shot_stats
                    .iter()
                    .any(|st| st.nonuniform_pct >= 0.5);
                if any_nonblank || el >= m.run_ms.saturating_add(m.blank_grace_ms) {
                    break;
                }
            }
        } else if now.duration_since(spawn_at).as_millis() as u64 >= m.boot_timeout_ms {
            status = "no_frame";
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if let Some((w, h, px)) = &last_frame {
        let fname = format!("{:02}_last.png", idx);
        if let Some(st) = save_png_stat(&out.join("shots").join(&fname), &fname, *w, *h, px) {
            r.shots.push(fname);
            r.shot_stats.push(st);
        }
    }
    if final_exit.is_none() {
        session.send(EngineCommand::Stop);
        if let Ok(res) = session
            .exit_rx
            .recv_timeout(Duration::from_millis(m.stop_timeout_ms))
        {
            final_exit = Some(res);
        }
    }
    // Let the worker thread finish unwinding / releasing the session.
    std::thread::sleep(Duration::from_millis(350));
    r.first_frame_ms = first_frame_at.map(|t| t.duration_since(spawn_at).as_millis() as u64);
    r.status = match (final_exit, status) {
        (Some(Ok(())), "ok") => {
            if r.frames == 0 {
                "exited_no_frame"
            } else if broke_by_exit {
                "self_exit"
            } else {
                "ok"
            }
        }
        (Some(Ok(())), s) => s,
        (Some(Err(e)), s) => {
            if s == "ok" {
                r.error = Some(e);
                "error"
            } else {
                r.error = Some(e);
                s
            }
        }
        (None, _) => "stop_timeout",
    }
    .to_string();
    println!("### done [{}] status={}", idx, r.status);
    let _ = std::io::stdout().flush();
    drop(log_guard);
    r.log_flags = scan_log_flags(&log_path);

    // ---- verdict ----
    if r.status != "ok" {
        r.reasons.push(format!("status={}", r.status));
    }
    if let Some(e) = &r.error {
        r.reasons.push(format!(
            "error={}",
            e.chars().take(120).collect::<String>().replace('\n', " ")
        ));
    }
    for f in &r.log_flags {
        if LOG_FATAL_PATTERNS.contains(&f.as_str()) {
            r.reasons.push(format!("log: {}", f));
        }
    }
    if r.shot_stats.is_empty() {
        if r.frames > 0 {
            r.reasons.push("no_saved_shot".to_string());
        }
    } else if let Some(st) = r.shot_stats.iter().max_by(|a, b| {
        a.nonuniform_pct
            .partial_cmp(&b.nonuniform_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    }) {
        // The final frames may fade to black when the harness requests Stop
        // (the game's exit confirmation), so the screen counts as blank only
        // when *every* captured frame is blank.
        if let Some(reason) = blank_reason(st) {
            r.reasons.push(reason);
        }
    }
    r.verdict = if r.reasons.is_empty() {
        "pass".to_string()
    } else {
        "fail".to_string()
    };
    r
}

fn manifest_sig(m: &Manifest) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    m.games.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn run_batch(m: Manifest) {
    let out = PathBuf::from(if m.out_dir.trim().is_empty() {
        MANIFEST_DIR.to_string()
    } else {
        m.out_dir.trim().to_string()
    });
    let _ = fs::create_dir_all(out.join("shots"));
    let _ = fs::create_dir_all(out.join("logs"));
    let _ = fs::remove_file(out.join("done.txt"));
    let results_path = out.join("results.json");
    let progress_path = out.join("progress.json");
    let meta_path = out.join("run_meta.json");
    let sig = manifest_sig(&m);
    let meta: Option<serde_json::Value> = read_json(&meta_path);
    let same_run = meta
        .as_ref()
        .and_then(|v| v.get("sig").and_then(|s| s.as_str()))
        .map(|s| s == sig)
        .unwrap_or(false);
    let mut results: Vec<GameResult> = if m.resume && same_run {
        read_json(&results_path).unwrap_or_default()
    } else {
        Vec::new()
    };
    write_json_atomic(
        &meta_path,
        &serde_json::json!({ "sig": sig, "total": m.games.len() }),
    );

    // Crash recovery: a progress marker without a matching result means the
    // previous process died while that game was running.
    if m.resume {
        if let Some(p) = read_json::<Progress>(&progress_path) {
            if p.index >= results.len() && p.index < m.games.len() {
                let entry = m.games[p.index].clone();
                eprintln!("[autotest] previous run died during [{}] {}", p.index, entry);
                results.push(GameResult {
                    index: p.index,
                    name: Path::new(&entry)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    entry,
                    status: "crashed".to_string(),
                    verdict: "fail".to_string(),
                    reasons: vec!["crashed_or_killed_during_test".to_string()],
                    ..Default::default()
                });
                write_json_atomic(&results_path, &results);
            }
            let _ = fs::remove_file(&progress_path);
        }
    }
    // Drop stale entries that are not a prefix of the current game list.
    if results.len() > m.games.len() {
        results.truncate(m.games.len());
    }
    write_json_atomic(&results_path, &results);

    let registry = EngineRegistry::with_builtin();
    let total = m.games.len();
    for idx in results.len()..total {
        let entry = m.games[idx].clone();
        let prog = Progress {
            index: idx,
            entry: entry.clone(),
            started: crate::core::now_unix(),
        };
        write_json_atomic(&progress_path, &prog);
        let res = run_one(idx, &entry, &m, &out, &registry);
        eprintln!(
            "[autotest] {}/{} [{}] {} => {} ({})",
            idx + 1,
            total,
            idx,
            entry,
            res.verdict,
            res.status
        );
        results.push(res);
        write_json_atomic(&results_path, &results);
        let _ = fs::remove_file(&progress_path);
    }
    let passed = results.iter().filter(|r| r.verdict == "pass").count();
    let _ = fs::write(
        out.join("done.txt"),
        format!(
            "done total={} pass={} fail={} epoch={}\n",
            total,
            passed,
            total.saturating_sub(passed),
            crate::core::now_unix()
        ),
    );
}

/// Returns `true` when a manifest was present and the batch ran (the caller
/// must not start the normal UI afterwards; this function exits the process).
pub fn maybe_run() -> bool {
    let manifest_path = Path::new(MANIFEST_DIR).join("manifest.json");
    if !manifest_path.is_file() {
        return false;
    }
    let manifest = match fs::read_to_string(&manifest_path)
        .map_err(|e| e.to_string())
        .and_then(|txt| serde_json::from_str::<Manifest>(&txt).map_err(|e| e.to_string()))
    {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("manifest error: {}\n", e);
            let _ = fs::write(Path::new(MANIFEST_DIR).join("error.txt"), &msg);
            eprintln!("[autotest] {}", msg.trim());
            std::process::exit(2);
        }
    };
    let _ = fs::remove_file(Path::new(MANIFEST_DIR).join("error.txt"));
    if !manifest.trace_methods.is_empty() {
        std::env::set_var("KRKR_RS_TRACE_METHODS", manifest.trace_methods.join(","));
    }
    if !manifest.trace_funcs.is_empty() {
        std::env::set_var("KRKR_RS_TRACE_TJSFUNC", manifest.trace_funcs.join(","));
    }
    let handle = std::thread::Builder::new()
        .name("kirilume-autotest".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || run_batch(manifest));
    match handle {
        Ok(h) => {
            let _ = h.join();
        }
        Err(e) => {
            let _ = fs::write(
                Path::new(MANIFEST_DIR).join("error.txt"),
                format!("spawn failed: {}\n", e),
            );
        }
    }
    std::process::exit(0);
}
