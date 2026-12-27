//! Kirilume Launcher — egui/eframe cross-platform launcher for Kirilume (krkr)
//! games.
//!
//! The launcher window is an eframe (winit + wgpu) window, and games render
//! into the same window as a canvas texture driven by
//! [`krkr_core::main::EmbeddedGame`] on a worker thread. Host-provided UI
//! (`System.inform`, `System.inputString`, the in-game `Window.menu`) is
//! drawn by egui modals over the canvas.

pub mod app;
pub mod core;
pub mod engine;
pub mod gesture;
pub mod host_ui;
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

/// Run the launcher UI on the current thread (desktop entry).
#[cfg(not(target_os = "android"))]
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
#[cfg(not(target_os = "android"))]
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
