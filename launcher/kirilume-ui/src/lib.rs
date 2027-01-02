//! Kirilume Launcher — egui/eframe cross-platform launcher for Kirilume (krkr)
//! games.
//!
//! The launcher window is an eframe (winit + wgpu) window, and games render
//! into the same window as a canvas texture driven by
//! [`krkr_core::main::EmbeddedGame`] on a worker thread. Host-provided UI
//! (`System.inform`, `System.inputString`, the in-game `Window.menu`) is
//! drawn by egui modals over the canvas.

/// `std::time` shim: `web-time` on wasm32 (browser clock), `std` otherwise.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod time {
    pub use std::time::*;
}

/// `std::time` shim: `web-time` on wasm32 (browser clock), `std` otherwise.
#[cfg(target_arch = "wasm32")]
pub(crate) mod time {
    pub use web_time::*;
}

pub mod app;
#[cfg(all(target_os = "android", feature = "autotest"))]
pub mod autotest;
pub mod core;
pub mod engine;
pub mod gesture;
pub mod host_ui;
pub mod ime;
pub mod theme;
pub mod touch_gesture;
pub mod vinput;
pub mod vpanel;

#[cfg(target_os = "android")]
static ANDROID_FILES_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
static ANDROID_VM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(target_os = "android")]
static ANDROID_ACTIVITY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Whether the activity was landscape before the current game started.
#[cfg(target_os = "android")]
static ANDROID_PREGAME_LANDSCAPE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "android")]
pub(crate) fn android_data_dir() -> Option<std::path::PathBuf> {
    ANDROID_FILES_DIR.get().cloned()
}

/// Ask Android to lock the activity to sensor landscape while a game runs
/// (`landscape = true`) or to restore the launcher's orientation afterwards.
/// The window stays the same NativeActivity (config changes are handled
/// without recreating it), so the launcher UI simply reflows.
#[cfg(target_os = "android")]
pub fn set_game_orientation(landscape: bool) {
    use std::sync::atomic::Ordering;

    use jni::objects::JObject;

    // ActivityInfo.SCREEN_ORIENTATION_*: portrait = 1, sensor landscape = 6,
    // unspecified = -1; Configuration.ORIENTATION_LANDSCAPE = 2.
    const PORTRAIT: i32 = 1;
    const SENSOR_LANDSCAPE: i32 = 6;
    const UNSPECIFIED: i32 = -1;
    const CONFIG_LANDSCAPE: i32 = 2;

    let vm_ptr = ANDROID_VM.load(Ordering::Acquire);
    let activity_ptr = ANDROID_ACTIVITY.load(Ordering::Acquire);
    if vm_ptr == 0 || activity_ptr == 0 {
        return;
    }
    // SAFETY: both pointers were captured from the live `AndroidApp` in
    // `android_main`; the JVM outlives the process.
    let vm = unsafe { jni::JavaVM::from_raw(vm_ptr as usize as *mut _) };
    let res = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let raw = activity_ptr as jni::sys::jobject;
        // SAFETY: unowned JNI global reference to the running Activity.
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        let orientation = if landscape {
            // Remember what the launcher was showing before locking landscape.
            let was_landscape = env
                .call_method(
                    &activity,
                    jni::jni_str!("getResources"),
                    jni::jni_sig!("()Landroid/content/res/Resources;"),
                    &[],
                )
                .and_then(|res| res.l())
                .and_then(|resources| {
                    env.call_method(
                        &resources,
                        jni::jni_str!("getConfiguration"),
                        jni::jni_sig!("()Landroid/content/res/Configuration;"),
                        &[],
                    )
                })
                .and_then(|res| res.l())
                .and_then(|config| {
                    env.get_field(&config, jni::jni_str!("orientation"), jni::jni_sig!("I"))
                })
                .and_then(|val| val.i())
                .map(|o| o == CONFIG_LANDSCAPE)
                .unwrap_or(false);
            ANDROID_PREGAME_LANDSCAPE.store(was_landscape, Ordering::Release);
            SENSOR_LANDSCAPE
        } else if ANDROID_PREGAME_LANDSCAPE.swap(false, Ordering::AcqRel) {
            // Launcher was landscape before (e.g. a tablet): let the system
            // pick again instead of forcing portrait.
            UNSPECIFIED
        } else {
            // Portrait launcher: an explicit portrait request also rotates
            // back when the device is lying flat (unspecified would not).
            PORTRAIT
        };
        env.call_method(
            &activity,
            jni::jni_str!("setRequestedOrientation"),
            jni::jni_sig!("(I)V"),
            &[jni::JValue::Int(orientation)],
        )?;
        Ok(())
    });
    if let Err(e) = res {
        eprintln!("kirilume: setRequestedOrientation failed: {e:?}");
    }
}

#[cfg(not(target_os = "android"))]
pub fn set_game_orientation(_landscape: bool) {}

#[cfg(target_os = "android")]
const READ_EXTERNAL_STORAGE: &str = "android.permission.READ_EXTERNAL_STORAGE";
#[cfg(target_os = "android")]
const REQUEST_PERMISSIONS_CODE: i32 = 0x4b52;
/// `applicationId` from `android/app/build.gradle.kts`.
#[cfg(target_os = "android")]
const ANDROID_APP_PACKAGE: &str = "app.kirilume.launcher";

/// Whether the launcher may read files from shared/external storage (the
/// game folders). Always `true` off Android.
///
/// Android 11+ (API 30) reads arbitrary folders through "All files access"
/// (`MANAGE_EXTERNAL_STORAGE`); older releases use the `READ_EXTERNAL_STORAGE`
/// runtime permission.
#[cfg(target_os = "android")]
pub fn file_access_granted() -> bool {
    use std::sync::atomic::Ordering;

    use jni::objects::JObject;

    let vm_ptr = ANDROID_VM.load(Ordering::Acquire);
    let activity_ptr = ANDROID_ACTIVITY.load(Ordering::Acquire);
    if vm_ptr == 0 || activity_ptr == 0 {
        return false;
    }
    // SAFETY: both pointers were captured from the live `AndroidApp` in
    // `android_main`; the JVM outlives the process.
    let vm = unsafe { jni::JavaVM::from_raw(vm_ptr as usize as *mut _) };
    let granted = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        if android_activity::AndroidApp::sdk_version() >= 30 {
            let res = env
                .call_static_method(
                    jni::jni_str!("android/os/Environment"),
                    jni::jni_str!("isExternalStorageManager"),
                    jni::jni_sig!("()Z"),
                    &[],
                )
                .and_then(|val| val.z())?;
            Ok(res)
        } else {
            let raw = activity_ptr as jni::sys::jobject;
            // SAFETY: unowned JNI global reference to the running Activity.
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let perm = env.new_string(READ_EXTERNAL_STORAGE)?;
            let res = env
                .call_method(
                    &activity,
                    jni::jni_str!("checkSelfPermission"),
                    jni::jni_sig!("(Ljava/lang/String;)I"),
                    &[jni::JValue::Object(&perm)],
                )
                .and_then(|val| val.i())?;
            // PackageManager.PERMISSION_GRANTED == 0.
            Ok(res == 0)
        }
    });
    granted.unwrap_or(false)
}

#[cfg(not(target_os = "android"))]
pub fn file_access_granted() -> bool {
    true
}

#[cfg(target_os = "android")]
fn open_all_files_access_settings(
    env: &mut jni::Env<'_>,
    activity: &jni::objects::JObject<'_>,
    action: &str,
    package_uri: Option<&str>,
) -> jni::errors::Result<()> {
    let action_j = env.new_string(action)?;
    let intent = env.new_object(
        jni::jni_str!("android/content/Intent"),
        jni::jni_sig!("(Ljava/lang/String;)V"),
        &[jni::JValue::Object(&action_j)],
    )?;
    if let Some(uri_str) = package_uri {
        let uri_j = env.new_string(uri_str)?;
        let uri = env
            .call_static_method(
                jni::jni_str!("android/net/Uri"),
                jni::jni_str!("parse"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[jni::JValue::Object(&uri_j)],
            )?
            .l()?;
        env.call_method(
            &intent,
            jni::jni_str!("setData"),
            jni::jni_sig!("(Landroid/net/Uri;)Landroid/content/Intent;"),
            &[jni::JValue::Object(&uri)],
        )?;
    }
    env.call_method(
        activity,
        jni::jni_str!("startActivity"),
        jni::jni_sig!("(Landroid/content/Intent;)V"),
        &[jni::JValue::Object(&intent)],
    )?;
    Ok(())
}

/// Open the system UI that grants shared-storage access: on Android 11+ the
/// per-app "All files access" settings screen (falling back to the global
/// list when the OEM lacks it), on Android 8–10 the runtime permission
/// dialog. No-op off Android; callers poll [`file_access_granted`] to observe
/// the user's answer.
#[cfg(target_os = "android")]
pub fn request_file_access() {
    use std::sync::atomic::Ordering;

    use jni::objects::{JObject, JObjectArray, JString};

    let vm_ptr = ANDROID_VM.load(Ordering::Acquire);
    let activity_ptr = ANDROID_ACTIVITY.load(Ordering::Acquire);
    if vm_ptr == 0 || activity_ptr == 0 {
        return;
    }
    // SAFETY: both pointers were captured from the live `AndroidApp` in
    // `android_main`; the JVM outlives the process.
    let vm = unsafe { jni::JavaVM::from_raw(vm_ptr as usize as *mut _) };
    let res = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let raw = activity_ptr as jni::sys::jobject;
        // SAFETY: unowned JNI global reference to the running Activity.
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        if android_activity::AndroidApp::sdk_version() >= 30 {
            // Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION
            let app_uri = format!("package:{ANDROID_APP_PACKAGE}");
            if open_all_files_access_settings(
                env,
                &activity,
                "android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION",
                Some(&app_uri),
            )
            .is_err()
            {
                // Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION
                open_all_files_access_settings(
                    env,
                    &activity,
                    "android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION",
                    None,
                )?;
            }
            Ok(())
        } else {
            let perm = env.new_string(READ_EXTERNAL_STORAGE)?;
            let perms = JObjectArray::<JString>::new(env, 1, &perm)?;
            env.call_method(
                &activity,
                jni::jni_str!("requestPermissions"),
                jni::jni_sig!("([Ljava/lang/String;I)V"),
                &[
                    jni::JValue::Object(perms.as_ref()),
                    jni::JValue::Int(REQUEST_PERMISSIONS_CODE),
                ],
            )?;
            Ok(())
        }
    });
    if let Err(e) = res {
        eprintln!("kirilume: request_file_access failed: {e:?}");
    }
}

#[cfg(not(target_os = "android"))]
pub fn request_file_access() {}

/// Run `f` with the running Android activity on the current thread.
/// Returns `None` before the activity handle is available (or on JNI errors).
#[cfg(target_os = "android")]
fn with_activity<R>(
    f: impl FnOnce(&mut jni::Env<'_>, &jni::objects::JObject<'_>) -> jni::errors::Result<R>,
) -> Option<R> {
    use std::sync::atomic::Ordering;

    use jni::objects::JObject;

    let vm_ptr = ANDROID_VM.load(Ordering::Acquire);
    let activity_ptr = ANDROID_ACTIVITY.load(Ordering::Acquire);
    if vm_ptr == 0 || activity_ptr == 0 {
        return None;
    }
    // SAFETY: both pointers were captured from the live `AndroidApp` in
    // `android_main`; the JVM outlives the process.
    let vm = unsafe { jni::JavaVM::from_raw(vm_ptr as usize as *mut _) };
    match vm.attach_current_thread(|env| -> jni::errors::Result<R> {
        let raw = activity_ptr as jni::sys::jobject;
        // SAFETY: unowned JNI global reference to the running Activity.
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        f(env, &activity)
    }) {
        Ok(value) => Some(value),
        Err(e) => {
            eprintln!("kirilume: jni call failed: {e:?}");
            None
        }
    }
}

// ---------- Android soft-keyboard bridge (hidden EditText in LauncherActivity) ----------

/// Seed the hidden Android `EditText` with `text` and open the soft keyboard.
/// No-op off Android.
#[cfg(target_os = "android")]
pub fn android_ime_show(text: &str) {
    let _ = with_activity(|env, activity| {
        let jtext = env.new_string(text)?;
        env.call_method(
            activity,
            jni::jni_str!("kirilumeImeShow"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[jni::JValue::Object(&jtext)],
        )?;
        Ok(())
    });
}

/// Replace the hidden `EditText` contents (Rust-side edits while the field is
/// focused on Android).
#[cfg(target_os = "android")]
pub fn android_ime_set_text(text: &str) {
    let _ = with_activity(|env, activity| {
        let jtext = env.new_string(text)?;
        env.call_method(
            activity,
            jni::jni_str!("kirilumeImeSetText"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[jni::JValue::Object(&jtext)],
        )?;
        Ok(())
    });
}

/// Close the Android soft keyboard and release the hidden `EditText` focus.
#[cfg(target_os = "android")]
pub fn android_ime_hide() {
    let _ = with_activity(|env, activity| {
        env.call_method(
            activity,
            jni::jni_str!("kirilumeImeHide"),
            jni::jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    });
}

/// Monotonic counter bumped by the hidden `EditText` on every text change.
#[cfg(target_os = "android")]
pub fn android_ime_seq() -> i64 {
    with_activity(|env, activity| {
        let class = env.get_object_class(activity)?;
        Ok(env
            .get_static_field(&class, jni::jni_str!("imeSeq"), jni::jni_sig!("J"))?
            .j()?)
    })
    .unwrap_or(0)
}

/// Current `(seq, text)` of the hidden Android `EditText` (includes the
/// in-progress IME composition, so pinyin candidates show up live).
#[cfg(target_os = "android")]
pub fn android_ime_state() -> (i64, String) {
    with_activity(|env, activity| {
        use jni::objects::JString;
        let class = env.get_object_class(activity)?;
        let seq = env
            .get_static_field(&class, jni::jni_str!("imeSeq"), jni::jni_sig!("J"))?
            .j()?;
        let text_val = env.get_static_field(
            &class,
            jni::jni_str!("imeText"),
            jni::jni_sig!("Ljava/lang/String;"),
        )?;
        if text_val.is_null() {
            return Ok((seq, String::new()));
        }
        let text_obj = text_val.l()?;
        let jstr = env.cast_local::<JString>(text_obj)?;
        let text: String = jstr.mutf8_chars(env)?.into();
        Ok((seq, text))
    })
    .unwrap_or((0, String::new()))
}

// ---------- Android system file / folder picker ----------

/// Outcome of the Android system file/folder picker launched by
/// [`android_pick_file`] / [`android_pick_folder`]; poll with
/// [`poll_android_pick`].
pub enum AndroidPick {
    Pending,
    Canceled,
    Picked(std::path::PathBuf),
    Failed,
}

#[cfg(target_os = "android")]
static ANDROID_PICK_SEEN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
#[cfg(target_os = "android")]
static ANDROID_PICK_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether a picker launched by [`android_pick_file`] / [`android_pick_folder`]
/// is awaiting a result.
pub fn android_pick_pending() -> bool {
    #[cfg(target_os = "android")]
    {
        ANDROID_PICK_PENDING.load(std::sync::atomic::Ordering::Acquire)
    }
    #[cfg(not(target_os = "android"))]
    {
        false
    }
}

/// Open the Android system document picker (`ACTION_OPEN_DOCUMENT`) to choose
/// an `.xp3` archive, starting in `initial_dir` when it maps to a storage
/// folder. Returns `false` when the picker could not be started; callers poll
/// [`poll_android_pick`] for the result.
#[cfg(target_os = "android")]
pub fn android_pick_file(initial_dir: &str) -> bool {
    let started = with_activity(|env, activity| {
        let jdir = env.new_string(initial_dir)?;
        env.call_method(
            activity,
            jni::jni_str!("kirilumeStartPick"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[jni::JValue::Object(&jdir)],
        )?;
        Ok(())
    })
    .is_some();
    if started {
        ANDROID_PICK_PENDING.store(true, std::sync::atomic::Ordering::Release);
    }
    started
}

/// Open the Android system folder picker (`ACTION_OPEN_DOCUMENT_TREE`),
/// starting in `initial_dir` when it maps to a storage folder. Returns `false`
/// when the picker could not be started; callers poll [`poll_android_pick`].
#[cfg(target_os = "android")]
pub fn android_pick_folder(initial_dir: &str) -> bool {
    let started = with_activity(|env, activity| {
        let jdir = env.new_string(initial_dir)?;
        env.call_method(
            activity,
            jni::jni_str!("kirilumeStartPickTree"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[jni::JValue::Object(&jdir)],
        )?;
        Ok(())
    })
    .is_some();
    if started {
        ANDROID_PICK_PENDING.store(true, std::sync::atomic::Ordering::Release);
    }
    started
}

/// Poll the Android system picker result. The picked document URI is first
/// resolved to its real path on shared storage (`/storage/emulated/0/...`);
/// only when the provider hides the real path (and `allow_copy` is set) is the
/// content copied into `dest_dir` as a fallback.
#[cfg(target_os = "android")]
pub fn poll_android_pick(dest_dir: &std::path::Path, allow_copy: bool) -> AndroidPick {
    use jni::objects::JString;

    if !ANDROID_PICK_PENDING.load(std::sync::atomic::Ordering::Acquire) {
        return AndroidPick::Pending;
    }
    let res = with_activity(|env, activity| -> jni::errors::Result<AndroidPick> {
        let class = env.get_object_class(activity)?;
        let seq = env
            .get_static_field(&class, jni::jni_str!("pickedSeq"), jni::jni_sig!("J"))?
            .j()?;
        if seq == ANDROID_PICK_SEEN.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(AndroidPick::Pending);
        }
        let uri_val = env.get_static_field(
            &class,
            jni::jni_str!("pickedUri"),
            jni::jni_sig!("Ljava/lang/String;"),
        )?;
        ANDROID_PICK_SEEN.store(seq, std::sync::atomic::Ordering::Release);
        ANDROID_PICK_PENDING.store(false, std::sync::atomic::Ordering::Release);
        if uri_val.is_null() {
            return Ok(AndroidPick::Canceled);
        }
        let uri_obj = uri_val.l()?;
        // Prefer the real shared-storage path behind the document URI so the
        // library records `/storage/emulated/0/...` (sibling patch/data files
        // keep working) instead of a copy in the app-private data dir.
        let resolved = env.call_method(
            activity,
            jni::jni_str!("kirilumePickResolve"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
            &[jni::JValue::Object(&uri_obj)],
        )?;
        if !resolved.is_null() {
            let path_obj = resolved.l()?;
            let jstr = env.cast_local::<JString>(path_obj)?;
            let path: String = jstr.mutf8_chars(env)?.into();
            return Ok(AndroidPick::Picked(std::path::PathBuf::from(path)));
        }
        if !allow_copy {
            return Ok(AndroidPick::Failed);
        }
        let dest = env.new_string(dest_dir.to_string_lossy().as_ref())?;
        let copied = env.call_method(
            activity,
            jni::jni_str!("kirilumePickCopy"),
            jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
            &[jni::JValue::Object(&uri_obj), jni::JValue::Object(&dest)],
        )?;
        if copied.is_null() {
            return Ok(AndroidPick::Failed);
        }
        let path_obj = copied.l()?;
        let jstr = env.cast_local::<JString>(path_obj)?;
        let path: String = jstr.mutf8_chars(env)?.into();
        Ok(AndroidPick::Picked(std::path::PathBuf::from(path)))
    });
    match res {
        Some(outcome) => outcome,
        None => AndroidPick::Failed,
    }
}

#[cfg(not(target_os = "android"))]
pub fn android_pick_file(_initial_dir: &str) -> bool {
    false
}

#[cfg(not(target_os = "android"))]
pub fn android_pick_folder(_initial_dir: &str) -> bool {
    false
}

/// Run the launcher UI on the current thread (desktop entry).
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
pub fn run() {
    let mut size = [1040.0_f32, 640.0_f32];
    if let Ok(v) = std::env::var("KIRILUME_WINDOW") {
        if let Some((w, h)) = v.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>()) {
                size = [w, h];
            }
        }
    }
    let icon = window_icon();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Kirilume")
        .with_app_id("kirilume")
        .with_inner_size(size)
        .with_min_inner_size([760.0, 520.0]);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Kirilume",
        options,
        Box::new(|cc| Ok(Box::new(app::LauncherApp::new(&cc.egui_ctx)))),
    ) {
        eprintln!("kirilume: failed to start UI: {e}");
    }
}

/// Window / taskbar icon decoded from the bundled PNG (256px master).
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?;
    let img = img.resize_exact(256, 256, image::imageops::FilterType::Lanczos3);
    let rgba = img.to_rgba8();
    Some(egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// Android entry point: the NativeActivity glue calls this with the
/// `AndroidApp` that eframe/winit need for their event loop.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "Rust" fn android_main(app: android_activity::AndroidApp) {
    // Device batch self-test (opt-in via `--features autotest` builds only).
    #[cfg(feature = "autotest")]
    if autotest::maybe_run() {
        return;
    }
    if let Some(dir) = app.internal_data_path() {
        let _ = ANDROID_FILES_DIR.set(dir);
    }
    // Keep raw JNI handles for `set_game_orientation` (landscape while playing).
    ANDROID_VM.store(
        app.vm_as_ptr() as usize,
        std::sync::atomic::Ordering::Release,
    );
    ANDROID_ACTIVITY.store(
        app.activity_as_ptr() as usize,
        std::sync::atomic::Ordering::Release,
    );
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "Kirilume",
        options,
        Box::new(|cc| Ok(Box::new(app::LauncherApp::new(&cc.egui_ctx)))),
    );
}

/// Web entry point: eframe WebRunner (WebGL/glow painter) on .
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start_web() {
    use wasm_bindgen::JsCast;

    let window = match web_sys::window() {
        Some(w) => w,
        None => return,
    };
    let document = match window.document() {
        Some(d) => d,
        None => return,
    };
    let canvas = match document
        .get_element_by_id("kirilume-canvas")
        .and_then(|el| el.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    {
        Some(c) => c,
        None => return,
    };
    let runner = eframe::WebRunner::new();
    wasm_bindgen_futures::spawn_local(async move {
        let result = runner
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(app::LauncherApp::new(&cc.egui_ctx)))),
            )
            .await;
        if let Err(e) = result {
            eprintln!("kirilume web start failed: {e:?}");
        }
    });
}
