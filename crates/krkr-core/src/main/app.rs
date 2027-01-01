//! Engine startup, winit event loop and shutdown.
//!
//! Input routing follows the original engine's `TVPWindow` / `WindowManager`
//! pipeline:
//! 1. OS input → window-level event (`onMouseDown`, `onKeyDown`, ...);
//! 2. `DrawDevice` → `LayerManager`: layer-tree routing (focus layer for
//!    keys/wheel, captured or hit-tested layer for mouse, ...).

use std::num::NonZeroU32;
use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tjs2::{ObjId, TjsThrow, Value, Vm};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
use winit::window::{Fullscreen, Window, WindowId};

use crate::classes::layer_core::LayerState;
use crate::classes::layer_input as li;
use crate::classes::timer;
use crate::classes::window::WindowState;
use crate::main::host::{host_handle, HostHandle};
use crate::main::boot::{boot_vm, describe_throw, env_flag, handle_script_error, log_boot};


const SS_SHIFT: i64 = 0x01;
const SS_ALT: i64 = 0x02;
const SS_CTRL: i64 = 0x04;
const SS_LEFT: i64 = 0x08;
const SS_RIGHT: i64 = 0x10;
const SS_MIDDLE: i64 = 0x20;
const SS_REPEAT: i64 = 0x80;

const VK_LBUTTON: i64 = 0x01;
const VK_RBUTTON: i64 = 0x02;
const VK_MBUTTON: i64 = 0x04;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static STOP_PROXY: std::sync::Mutex<Option<EventLoopProxy<()>>> = std::sync::Mutex::new(None);

/// Ask the game running in this process to exit (launcher "stop game").
/// Safe to call from any thread; a no-op while no game is running.
pub fn request_exit() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    if let Ok(proxy) = STOP_PROXY.lock() {
        if let Some(proxy) = proxy.as_ref() {
            let _ = proxy.send_event(());
        }
    }
}

thread_local! {
    /// winit permits a single `EventLoop` per process, so the engine keeps it
    /// on the thread that runs games and re-runs it with
    /// `run_app_on_demand` for every session: an embedding host (the launcher
    /// process) can start one game after another without spawning children.
    static ENGINE_EVENT_LOOP: RefCell<Option<EventLoop<()>>> = const { RefCell::new(None) };
}



pub fn run_game(data_path: &Path) -> Result<(), String> {
    run_game_inner(
        data_path,
        #[cfg(target_os = "android")]
        None,
    )
}

/// Android entry point: runs a game on the winit event loop bound to the
/// `NativeActivity`'s `AndroidApp`.
#[cfg(target_os = "android")]
pub fn run_game_android(
    data_path: &Path,
    android_app: winit::platform::android::activity::AndroidApp,
) -> Result<(), String> {
    run_game_inner(data_path, Some(android_app))
}

fn run_game_inner(
    data_path: &Path,
    #[cfg(target_os = "android")] android_app: Option<winit::platform::android::activity::AndroidApp>,
) -> Result<(), String> {
    log_boot(&format!("kirilume: opening {}", data_path.display()));
    // AutoTest / -at_harness runs default to hidden-window + silent audio so
    // automated checks never pop up windows or make noise; explicit
    // KRKR_RS_OFFSCREEN / KRKR_RS_SILENT values override the defaults.
    let autotest = env_flag("KRKR_RS_AUTOTEST").unwrap_or(false)
        || std::env::var("KRKR_RS_AT_HARNESS")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    let offscreen = env_flag("KRKR_RS_OFFSCREEN").unwrap_or(autotest);
    let silent = env_flag("KRKR_RS_SILENT").unwrap_or(autotest);
    let (mut vm, host) = boot_vm(data_path, silent)?;
    if let Ok(hpath) = std::env::var("KRKR_RS_AT_HARNESS") {
        if !hpath.is_empty() {
            let src = std::fs::read_to_string(&hpath)
                .map_err(|e| format!("cannot read harness {}: {}", hpath, e))?;
            match vm.eval_source(&src) {
                Ok(_) => {}
                Err(e) => {
                    let desc = describe_throw(&vm, &e);
                    eprintln!("autotest harness error: {}", desc);
                }
            }
            if host.borrow().exit_requested {
                return Ok(());
            }
        }
    }
    log_boot("kirilume: startup complete, entering main loop");
    let auto_exit_ms: Option<u64> = std::env::var("KRKR_RS_AUTO_EXIT_MS")
        .ok()
        .and_then(|s| s.parse().ok());
    let shot_path: Option<String> = std::env::var("KRKR_RS_SHOT").ok();
    let mut app = App {
        vm,
        host,
        os_window: None,
        mods: 0,
        mouse_left: false,
        mouse_right: false,
        mouse_middle: false,
        active_touch: None,
        touch_ids: Vec::new(),
        exit_after: auto_exit_ms.map(|ms| Instant::now() + Duration::from_millis(ms)),
        shot_path,
        auto_tap_ms: std::env::var("KRKR_RS_AUTO_TAP_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|&n| n > 0),
        next_auto_tap: Instant::now(),
        next_auto_tap_step: 0,
        last_canvas: None,
        active: true,
        suspended: false,
        offscreen,
        gc_last_len: 0,
        gc_last_collect: Instant::now(),
    };
    // Reset per-session stop state, then re-run the thread's EventLoop (built
    // once, reused across games via `run_app_on_demand`).
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    ENGINE_EVENT_LOOP.with(|slot| -> Result<(), String> {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            #[cfg(windows)]
            let event_loop = {
                use winit::platform::windows::EventLoopBuilderExtWindows;
                EventLoop::builder()
                    .with_any_thread(true)
                    .build()
                    .map_err(|e| format!("event loop: {}", e))?
            };
            #[cfg(target_os = "linux")]
            let event_loop = {
                use winit::platform::x11::EventLoopBuilderExtX11;
                EventLoop::builder()
                    .with_any_thread(true)
                    .build()
                    .map_err(|e| format!("event loop: {}", e))?
            };
            #[cfg(target_os = "android")]
            let event_loop = {
                use winit::platform::android::EventLoopBuilderExtAndroid;
                let mut builder = EventLoop::builder();
                let app = android_app
                    .clone()
                    .ok_or_else(|| "android event loop requires an AndroidApp".to_string())?;
                builder.with_android_app(app);
                builder.build().map_err(|e| format!("event loop: {}", e))?
            };
            #[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "android")))]
            let event_loop = EventLoop::new().map_err(|e| format!("event loop: {}", e))?;
            if let Ok(mut proxy) = STOP_PROXY.lock() {
                *proxy = Some(event_loop.create_proxy());
            }
            *guard = Some(event_loop);
        }
        let event_loop = guard.as_mut().expect("event loop is initialized");
        event_loop
            .run_app_on_demand(&mut app)
            .map_err(|e| format!("event loop: {}", e))
    })?;
    // Save a screenshot if requested (for automated verification).
    if let Some(path) = &app.shot_path {
        if app.last_canvas.as_ref().map(|(w, _, _)| *w == 0).unwrap_or(true) {
            let (w, h, px) = crate::classes::layer_core::render_active_window_frame(&mut app.vm);
            app.last_canvas = Some((w, h, px));
        }
        if let Some(canvas) = &app.last_canvas {
            let (w, h, px) = canvas;
            if let Some(img) = image::RgbaImage::from_raw(*w, *h, px.clone()) {
                if let Err(e) = img.save(path) {
                    eprintln!("failed to save screenshot {}: {}", path, e);
                }
            }
        }
    }
    // Release the shared GPU runtime (its surface holds an `Arc<Window>`
    // clone) and drop the session so the game window is really closed before
    // the engine thread picks up the next game.
    crate::render::wgpu_ctx::shutdown();
    drop(app);
    #[cfg(windows)]
    pump_pending_window_messages();
    Ok(())
}

/// winit destroys a Windows window from a message posted to the window
/// procedure, which only runs inside a message pump. Once the event loop has
/// returned there is none, so pump the thread's queue once here to let the
/// deferred `DestroyWindow` of the finished session's game window run.
#[cfg(windows)]
fn pump_pending_window_messages() {
    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }
    const PM_REMOVE: u32 = 0x0001;
    let mut msg: Msg = unsafe { std::mem::zeroed() };
    for _ in 0..64 {
        let has = unsafe { PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) };
        if has == 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct App {
    vm: Vm,
    host: HostHandle,
    os_window: Option<Arc<Window>>,
    mods: i64,
    mouse_left: bool,
    mouse_right: bool,
    mouse_middle: bool,
    /// Finger id currently mapped to the left mouse button (touch devices).
    active_touch: Option<u64>,
    /// Every finger currently down; a third simultaneous touch opens the
    /// in-game menu.
    touch_ids: Vec<u64>,
    exit_after: Option<Instant>,
    shot_path: Option<String>,
    /// Optional automated input for flow testing: inject a click + Enter every
    /// `auto_tap_ms` to advance title screens and dialogue.
    auto_tap_ms: Option<u64>,
    next_auto_tap: Instant,
    next_auto_tap_step: u64,
    last_canvas: Option<(u32, u32, Vec<u8>)>,
    active: bool,
    /// True between `suspended` and `resumed` (Android activity paused, e.g.
    /// while the launcher overlay is in front): the loop freezes instead of
    /// rendering to a surface that no longer exists.
    suspended: bool,
    offscreen: bool,
    gc_last_len: usize,
    gc_last_collect: Instant,
}

impl App {
    fn main_window(&self) -> Option<ObjId> {
        let id = self.host.borrow().main_window?;
        if self.vm.arena.get(id).is_some() {
            Some(id)
        } else {
            None
        }
    }

    fn move_pointer(&mut self, x: i64, y: i64) {
        // winit reports physical window pixels; the presentation and
        // input conversion both use this same viewport space.
        {
            let mut hb = self.host.borrow_mut();
            hb.mouse_x = x;
            hb.mouse_y = y;
        }
        let shift = self.shift_flags(false);
        if let Some((win, lx, ly)) = crate::classes::layer_core::active_window_point(&self.vm, x, y) {
            self.invoke_window_on(
                win,
                "onMouseMove",
                vec![Value::Integer(lx), Value::Integer(ly), Value::Integer(shift)],
            );
            if let Err(e) = li::fire_mouse_move(&mut self.vm, win, lx, ly, shift) {
                self.handle_err(e);
            }
        }
    }

    fn button_press(&mut self, mb: i64) {
        let (x, y) = {
            let hb = self.host.borrow();
            (hb.mouse_x, hb.mouse_y)
        };
        let mapped = crate::classes::layer_core::active_window_point(&self.vm, x, y);
        match mb {
            0 => self.mouse_left = true,
            1 => self.mouse_right = true,
            2 => self.mouse_middle = true,
            _ => {}
        }
        if let Some(h) = host_handle(&self.vm) {
            let vk = match mb {
                0 => VK_LBUTTON,
                1 => VK_RBUTTON,
                2 => VK_MBUTTON,
                _ => 0,
            };
            if vk != 0 {
                let mut hb = h.borrow_mut();
                hb.key_state.insert(vk, true);
                hb.key_async_pressed.insert(vk);
            }
        }
        let shift = self.shift_flags(false);
        if let Some((win, lx, ly)) = mapped {
            self.invoke_window_on(
                win,
                "onMouseDown",
                vec![
                    Value::Integer(lx),
                    Value::Integer(ly),
                    Value::Integer(mb),
                    Value::Integer(shift),
                ],
            );
            if let Err(e) = li::fire_mouse_down(&mut self.vm, win, lx, ly, mb, shift) {
                self.handle_err(e);
            }
        }
    }

    fn button_release(&mut self, mb: i64) {
        let (x, y) = {
            let hb = self.host.borrow();
            (hb.mouse_x, hb.mouse_y)
        };
        let mapped = crate::classes::layer_core::active_window_point(&self.vm, x, y);
        // The click event (left button) is posted before the button state is
        // cleared (KRKR_Trig_MouseUp).
        if mb == 0 {
            if let Some((win, lx, ly)) = mapped {
                self.invoke_window_on(
                    win,
                    "onClick",
                    vec![Value::Integer(lx), Value::Integer(ly)],
                );
                if let Err(e) = li::fire_click(&mut self.vm, win, lx, ly) {
                    self.handle_err(e);
                }
            }
        }
        match mb {
            0 => self.mouse_left = false,
            1 => self.mouse_right = false,
            2 => self.mouse_middle = false,
            _ => {}
        }
        if let Some(h) = host_handle(&self.vm) {
            let vk = match mb {
                0 => VK_LBUTTON,
                1 => VK_RBUTTON,
                2 => VK_MBUTTON,
                _ => 0,
            };
            if vk != 0 {
                h.borrow_mut().key_state.remove(&vk);
            }
        }
        let shift = self.shift_flags(false);
        if let Some((win, lx, ly)) = mapped {
            self.invoke_window_on(
                win,
                "onMouseUp",
                vec![
                    Value::Integer(lx),
                    Value::Integer(ly),
                    Value::Integer(mb),
                    Value::Integer(shift),
                ],
            );
            if let Err(e) = li::fire_mouse_up(&mut self.vm, win, lx, ly, mb, shift) {
                self.handle_err(e);
            }
        }
    }

    /// Clear left-button state without delivering click/mouse-up events
    /// (used when a multi-touch gesture turns into the in-game menu).
    fn release_pointer_silently(&mut self) {
        self.mouse_left = false;
        if let Some(h) = host_handle(&self.vm) {
            h.borrow_mut().key_state.remove(&VK_LBUTTON);
        }
    }

    /// Create the wgpu surface / presenter for `win` and install it on the
    /// host. Called on window creation and again when a suspended activity
    /// resumes with a fresh native surface (Android).
    fn install_presenter(&mut self, win: Arc<Window>, _event_loop: &ActiveEventLoop) -> bool {
        // Release the previous presenter/surface before re-initialising the
        // shared wgpu runtime for the (possibly new) native window.
        self.host.borrow_mut().presenter = None;
        let _ = crate::render::wgpu_ctx::init_window(Some(win.clone()), !self.offscreen);
        // Visible runs use GPU presentation (frame uploaded at design
        // resolution, GPU scales/letterboxes it). Hidden offscreen
        // runs skip presentation unless explicitly requested for tests.
        let force_gpu = std::env::var("KRKR_RS_GPU_PRESENT")
            .map(|v| {
                let s = v.trim().to_ascii_lowercase();
                !(s.is_empty() || s == "0" || s == "false" || s == "no")
            })
            .unwrap_or(false);
        let gpu_present = !self.offscreen || force_gpu;
        let mut presenter: Option<Box<dyn FnMut(u32, u32, &[u8])>> = None;
        if gpu_present {
            let host = crate::render::wgpu_ctx::current();
            if let Some(mut gpu) = host.and_then(crate::render::gpu_present::GpuPresenter::new) {
                presenter = Some(Box::new(move |w: u32, h: u32, pixels: &[u8]| {
                    gpu.present(w, h, pixels);
                }));
            } else if !self.offscreen {
                eprintln!("[present] GPU presentation unavailable, using CPU fallback");
            }
        }
        if presenter.is_none() && !self.offscreen {
            presenter = make_cpu_presenter(win.clone());
            if presenter.is_none() {
                eprintln!("failed to initialize window presenter");
                return false;
            }
        }
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let mut hb = self.host.borrow_mut();
            hb.presenter = presenter;
            let sz = win.inner_size();
            if sz.width > 0 && sz.height > 0 {
                hb.window_px = Some((sz.width, sz.height));
            }
            if let Ok(handle) = win.window_handle() {
                if let RawWindowHandle::Win32(h) = handle.as_raw() {
                    hb.hwnd = Some(h.hwnd.get());
                }
            }
            hb.need_render = true;
        }
        true
    }

    fn window_size_and_title(&self) -> (u32, u32, String) {
        if let Some(wid) = self.main_window() {
            if let Ok(ws) = self.vm.native_state::<WindowState>(wid) {
                let w = if ws.inner_width > 0 { ws.inner_width } else { ws.width };
                let h = if ws.inner_height > 0 { ws.inner_height } else { ws.height };
                let w = if w > 0 { w as u32 } else { 640 };
                let h = if h > 0 { h as u32 } else { 480 };
                let title = if !ws.caption.is_empty() {
                    ws.caption.clone()
                } else {
                    self.host.borrow().title.clone()
                };
                return (w, h, title);
            }
        }
        let hb = self.host.borrow();
        let w = if hb.screen_width > 0 { hb.screen_width as u32 } else { 640 };
        let h = if hb.screen_height > 0 { hb.screen_height as u32 } else { 480 };
        (w, h, hb.title.clone())
    }

    fn handle_err(&mut self, err: TjsThrow) {
        handle_script_error(&mut self.vm, &self.host, err);
    }

    fn active_window(&self) -> Option<ObjId> {
        crate::classes::layer_core::active_window_id(&self.vm)
    }

    fn invoke_window_on(&mut self, win: ObjId, name: &str, args: Vec<Value>) {
        if self.vm.arena.get(win).is_none() {
            return;
        }
        let visible = self
            .vm
            .native_state::<WindowState>(win)
            .map(|ws| ws.visible)
            .unwrap_or(true);
        if !visible {
            return;
        }
        match self.vm.invoke_member(win, name, args) {
            Ok(_) => {}
            Err(e) => self.handle_err(e),
        }
    }

    fn invoke_window(&mut self, name: &str, args: Vec<Value>) {
        if let Some(win) = self.active_window() {
            self.invoke_window_on(win, name, args);
        }
    }

    fn shift_flags(&self, repeat: bool) -> i64 {
        let mut s = self.mods & (SS_SHIFT | SS_ALT | SS_CTRL);
        if self.mouse_left {
            s |= SS_LEFT;
        }
        if self.mouse_right {
            s |= SS_RIGHT;
        }
        if self.mouse_middle {
            s |= SS_MIDDLE;
        }
        if repeat {
            s |= SS_REPEAT;
        }
        s
    }

    /// Window-level `onKeyPress` + layer `PrimaryKeyPress`.
    fn dispatch_key_press(&mut self, code: i64) {
        let Some(win) = self.active_window() else {
            return;
        };
        let visible = self
            .vm
            .native_state::<WindowState>(win)
            .map(|ws| ws.visible)
            .unwrap_or(true);
        if !visible {
            return;
        }
        let use_mouse_key = self
            .vm
            .native_state::<WindowState>(win)
            .map(|ws| ws.use_mouse_key)
            .unwrap_or(false);
        if use_mouse_key && (code == 0x1b || code == 13 || code == 32) {
            return;
        }
        let ch = char::from_u32(code as u32)
            .map(|c| c.to_string())
            .unwrap_or_default();
        if let Err(e) = self
            .vm
            .invoke_member(win, "onKeyPress", vec![Value::string(ch)])
        {
            self.handle_err(e);
        }
        if let Err(e) = li::fire_key_press(&mut self.vm, win, code) {
            self.handle_err(e);
        }
    }

    fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if let Some(win) = self.active_window().or_else(|| self.main_window()) {
            if let Ok(ws) = self.vm.native_state_mut::<WindowState>(win) {
                ws.active = active;
            }
            let name = if active { "onActivate" } else { "onDeactivate" };
            if self.vm.has_member(win, name).unwrap_or(false) {
                if let Err(e) = self.vm.invoke_member(win, name, Vec::new()) {
                    self.handle_err(e);
                }
            }
        }
        // System.onActivate / System.onDeactivate
        let sys_name = if active { "onActivate" } else { "onDeactivate" };
        if let Value::Object(sys) = self.vm.get_global("System") {
            if let Ok(f) = self.vm.get_property(sys, sys_name) {
                if !f.is_void() {
                    if let Err(e) = self.vm.call_value(f, None, Vec::new()) {
                        self.handle_err(e);
                    }
                }
            }
        }
        // Audio focus muting (globalFocusMode).
        if let Some(h) = host_handle(&self.vm) {
            let mut hb = h.borrow_mut();
            let mode = hb.audio_global_focus_mode;
            hb.audio_focus_muted = !active && mode >= 2;
            let gv = hb.audio_global_volume as f32 / 100000.0;
            let mute = if hb.audio_focus_muted {
                hb.audio_mute_volume as f32 / 100000.0
            } else {
                1.0
            };
            hb.audio.set_global_volume(gv * mute);
        }
    }

    fn render(&mut self) {
        let Some(win) = self.os_window.clone() else {
            return;
        };
        let title = self.window_size_and_title().2;
        win.set_title(&title);
        {
            let sz = win.inner_size();
            if sz.width > 0 && sz.height > 0 {
                self.host.borrow_mut().window_px = Some((sz.width, sz.height));
            }
        }
        let gpu_ok = crate::classes::layer_core::try_render_gpu_frame(&mut self.vm);
        if gpu_ok {
            if self.shot_path.is_some() {
                let (w, h, canvas) =
                    crate::classes::layer_core::render_active_window_frame(&mut self.vm);
                self.last_canvas = Some((w, h, canvas));
            } else if self.last_canvas.is_none() {
                self.last_canvas = Some((0, 0, Vec::new()));
            }
            {
                let mut hb = self.host.borrow_mut();
                hb.frame_count = hb.frame_count.saturating_add(1);
            }
            return;
        }
        let (w, h, canvas) = crate::classes::layer_core::render_active_window_frame(&mut self.vm);
        if self.shot_path.is_some() {
            self.last_canvas = Some((w, h, canvas.clone()));
        } else if self.last_canvas.is_none() {
            // Mark that a frame was produced without cloning the whole canvas
            // on every present.
            self.last_canvas = Some((w, h, Vec::new()));
        }
        crate::main::host::present_frame(&mut self.vm, w, h, &canvas);
        {
            let mut hb = self.host.borrow_mut();
            hb.frame_count = hb.frame_count.saturating_add(1);
        }
    }
}

/// Scale the active-window frame into the OS window buffer like the
/// reference software backend: uniform non-stretch fit, centered letterbox,
/// black background, bilinear filtering on non-integer scales.


fn map_key(key: &Key) -> Option<i64> {
    match key {
        Key::Character(s) => {
            let ch = s.chars().next()?;
            if ch.is_ascii() {
                Some(ch.to_ascii_uppercase() as i64)
            } else {
                Some(ch as i64)
            }
        }
        Key::Named(named) => match named {
            NamedKey::Enter => Some(13),
            NamedKey::Space => Some(32),
            NamedKey::Escape => Some(27),
            NamedKey::Tab => Some(9),
            NamedKey::Backspace => Some(8),
            NamedKey::Delete => Some(46),
            NamedKey::Insert => Some(45),
            NamedKey::ArrowLeft => Some(37),
            NamedKey::ArrowUp => Some(38),
            NamedKey::ArrowRight => Some(39),
            NamedKey::ArrowDown => Some(40),
            NamedKey::Home => Some(36),
            NamedKey::End => Some(35),
            NamedKey::PageUp => Some(33),
            NamedKey::PageDown => Some(34),
            NamedKey::Shift => Some(16),
            NamedKey::Control => Some(17),
            NamedKey::Alt => Some(18),
            NamedKey::F1 => Some(112),
            NamedKey::F2 => Some(113),
            NamedKey::F3 => Some(114),
            NamedKey::F4 => Some(115),
            NamedKey::F5 => Some(116),
            NamedKey::F6 => Some(117),
            NamedKey::F7 => Some(118),
            NamedKey::F8 => Some(119),
            NamedKey::F9 => Some(120),
            NamedKey::F10 => Some(121),
            NamedKey::F11 => Some(122),
            NamedKey::F12 => Some(123),
            _ => None,
        },
        _ => None,
    }
}

fn mouse_button_code(button: MouseButton) -> i64 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
        MouseButton::Other(_) => 5,
    }
}

/// Software fallback presenter (used only when GPU presentation is
/// unavailable or explicitly disabled, e.g. hidden offscreen tests): the whole
/// window frame is rescaled on the CPU with `present_scale`.
fn make_cpu_presenter(win: Arc<Window>) -> Option<Box<dyn FnMut(u32, u32, &[u8])>> {
    let context = match softbuffer::Context::new(win.clone()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("softbuffer context failed: {}", e);
            return None;
        }
    };
    let surface = match softbuffer::Surface::new(&context, win.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("softbuffer surface failed: {}", e);
            return None;
        }
    };
    let mut surface = Some(surface);
    let winp = win;
    Some(Box::new(move |w: u32, h: u32, pixels: &[u8]| {
        let sz = winp.inner_size();
        let (bw, bh) = if sz.width > 0 && sz.height > 0 {
            (sz.width, sz.height)
        } else {
            (w, h)
        };
        if let (Some(nw), Some(nh)) = (NonZeroU32::new(bw), NonZeroU32::new(bh)) {
            if let Some(surface) = surface.as_mut() {
                let _ = surface.resize(nw, nh);
                if let Ok(mut buf) = surface.buffer_mut() {
                    crate::render::present_scale(&mut buf, bw, bh, pixels, w, h);
                    let _ = buf.present();
                }
            }
        }
    }))
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.suspended = false;
        if let Some(win) = self.os_window.clone() {
            // Activity resumed (e.g. returning from the Tauri host-UI overlay
            // on Android): the native surface is new, so rebuild the presenter.
            if !self.install_presenter(win, event_loop) {
                event_loop.exit();
            }
            return;
        }
        let (w, h, title) = self.window_size_and_title();
        // The reference creates the OS window at the game's pixel size
        // (SDL window coordinates are physical pixels), not scaled by the
        // desktop DPI factor.
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(PhysicalSize::new(w.max(1), h.max(1)))
            .with_resizable(true)
            .with_visible(!self.offscreen);
        match event_loop.create_window(attrs) {
            Ok(win) => {
                let win = Arc::new(win);
                if !self.install_presenter(win.clone(), event_loop) {
                    return;
                }
                self.os_window = Some(win);
            }
            Err(e) => {
                eprintln!("failed to create window: {}", e);
                event_loop.exit();
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // The native surface is being destroyed (Android activity paused /
        // stopped, e.g. the launcher overlay came to front). Release the
        // presenter and freeze the loop; `resumed` rebuilds the surface.
        self.suspended = true;
        self.host.borrow_mut().presenter = None;
        crate::render::wgpu_ctx::shutdown();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        if STOP_REQUESTED.swap(false, Ordering::SeqCst) {
            // Same shutdown path as `System.terminate`: close-query the main
            // window; `about_to_wait` exits the loop once the flag is set.
            crate::classes::window::initiate_termination(&mut self.vm);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if let Some(win) = self.active_window().or_else(|| self.main_window()) {
                    if let Err(e) =
                        crate::classes::window::close_window_native(&mut self.vm, win)
                    {
                        self.handle_err(e);
                    }
                    if self.host.borrow().exit_requested {
                        event_loop.exit();
                    }
                } else {
                    event_loop.exit();
                }
            }
            WindowEvent::Focused(active) => {
                self.set_active(active);
            }
            WindowEvent::ModifiersChanged(mods) => {
                let st = mods.state();
                let mut m = 0i64;
                if st.shift_key() {
                    m |= SS_SHIFT;
                }
                if st.alt_key() {
                    m |= SS_ALT;
                }
                if st.control_key() {
                    m |= SS_CTRL;
                }
                self.mods = m;
            }
            WindowEvent::CursorMoved { position, .. } => {
                // winit reports physical window pixels; the presentation and
                // input conversion both use this same viewport space.
                self.move_pointer(position.x as i64, position.y as i64);
            }
            WindowEvent::Touch(touch) => {
                // Touch devices have no mouse: map the primary finger to the
                // left button (tap = click, drag = move). Three fingers at
                // once open the in-game menu without generating a click.
                let x = touch.location.x as i64;
                let y = touch.location.y as i64;
                match touch.phase {
                    TouchPhase::Started => {
                        if !self.touch_ids.contains(&touch.id) {
                            self.touch_ids.push(touch.id);
                        }
                        if self.touch_ids.len() >= 3 {
                            if self.active_touch.is_some() {
                                self.active_touch = None;
                                self.release_pointer_silently();
                            }
                            self.touch_ids.clear();
                            if let Err(e) = crate::classes::menu::invoke_active_window_menu(
                                &mut self.vm,
                                x,
                                y,
                            ) {
                                self.handle_err(e);
                            }
                        } else if self.active_touch.is_none() && self.touch_ids.len() == 1 {
                            self.active_touch = Some(touch.id);
                            self.move_pointer(x, y);
                            self.button_press(0);
                        }
                    }
                    TouchPhase::Moved => {
                        if self.active_touch == Some(touch.id) {
                            self.move_pointer(x, y);
                        }
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.touch_ids.retain(|id| *id != touch.id);
                        if self.active_touch == Some(touch.id) {
                            self.active_touch = None;
                            self.button_release(0);
                        }
                    }
                }
            }
            WindowEvent::CursorEntered { .. } => {
                self.invoke_window("onMouseEnter", Vec::new());
            }
            WindowEvent::CursorLeft { .. } => {
                self.invoke_window("onMouseLeave", Vec::new());
                if let Some(win) = self.active_window() {
                    if let Err(e) = li::mouse_out_of_window(&mut self.vm, win) {
                        self.handle_err(e);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let mb = mouse_button_code(button);
                match state {
                    ElementState::Pressed => self.button_press(mb),
                    ElementState::Released => self.button_release(mb),
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    // winit positive y is wheel up; reference
                    // KRKR_Trig_MouseScroll posts -120 for wheel up.
                    MouseScrollDelta::LineDelta(_, y) => {
                        if y > 0.0 {
                            -120
                        } else if y < 0.0 {
                            120
                        } else {
                            0
                        }
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        let s = self
                            .os_window
                            .as_ref()
                            .map(|w| w.scale_factor())
                            .unwrap_or(1.0);
                        (-p.y / s) as i64
                    }
                };
                let (x, y) = {
                    let hb = self.host.borrow();
                    (hb.mouse_x, hb.mouse_y)
                };
                let shift = self.shift_flags(false);
                if let Some((win, lx, ly)) =
                    crate::classes::layer_core::active_window_point(&self.vm, x, y)
                {
                    self.invoke_window_on(
                        win,
                        "onMouseWheel",
                        vec![
                            Value::Integer(shift),
                            Value::Integer(d),
                            Value::Integer(lx),
                            Value::Integer(ly),
                        ],
                    );
                    if let Err(e) = li::fire_mouse_wheel(&mut self.vm, win, shift, d, lx, ly) {
                        self.handle_err(e);
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // Android: hardware/gesture Back exits the game; returning from
                // android_main lets android-activity finish the NativeActivity.
                #[cfg(target_os = "android")]
                if event.state == ElementState::Pressed
                    && matches!(event.logical_key, Key::Named(NamedKey::BrowserBack))
                {
                    event_loop.exit();
                    return;
                }
                let Some(key) = map_key(&event.logical_key) else {
                    return;
                };
                // Host-triggered in-game menu: plain F1 pops up the active
                // window's root menu (`Window.menu` tree, KAG3 system menu).
                if event.state == ElementState::Pressed
                    && !event.repeat
                    && self.mods == 0
                    && matches!(event.logical_key, Key::Named(NamedKey::F1))
                {
                    if let Err(e) =
                        crate::classes::menu::invoke_active_window_menu(&mut self.vm, 0, 0)
                    {
                        self.handle_err(e);
                    }
                    return;
                }
                let shift = self.shift_flags(event.repeat);
                match event.state {
                    ElementState::Pressed => {
                        if let Some(h) = host_handle(&self.vm) {
                            let mut hb = h.borrow_mut();
                            hb.key_state.insert(key, true);
                            hb.key_async_pressed.insert(key);
                        }
                        self.invoke_window(
                            "onKeyDown",
                            vec![Value::Integer(key), Value::Integer(shift)],
                        );
                        if let Some(win) = self.active_window() {
                            if let Err(e) = li::fire_key_down(&mut self.vm, win, key, shift) {
                                self.handle_err(e);
                            }
                        }
                        // Text input → onKeyPress
                        let ctrl_alt = shift & (SS_CTRL | SS_ALT) != 0;
                        let mut pressed_chars: Vec<i64> = Vec::new();
                        if !ctrl_alt {
                            if let Some(text) = &event.text {
                                for ch in text.chars() {
                                    pressed_chars.push(ch as i64);
                                }
                            }
                        }
                        if pressed_chars.is_empty() && !ctrl_alt {
                            match &event.logical_key {
                                Key::Named(NamedKey::Enter) => pressed_chars.push(13),
                                Key::Named(NamedKey::Escape) => pressed_chars.push(27),
                                Key::Named(NamedKey::Tab) => pressed_chars.push(9),
                                Key::Named(NamedKey::Backspace) => pressed_chars.push(8),
                                Key::Named(NamedKey::Space) => pressed_chars.push(32),
                                Key::Character(s) if !s.is_empty() => {
                                    if let Some(ch) = s.chars().next() {
                                        if !ch.is_control() {
                                            pressed_chars.push(ch as i64);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        for code in pressed_chars {
                            self.dispatch_key_press(code);
                        }
                    }
                    ElementState::Released => {
                        if let Some(h) = host_handle(&self.vm) {
                            h.borrow_mut().key_state.remove(&key);
                        }
                        self.invoke_window(
                            "onKeyUp",
                            vec![Value::Integer(key), Value::Integer(shift)],
                        );
                        if let Some(win) = self.active_window() {
                            if let Err(e) = li::fire_key_up(&mut self.vm, win, key, shift) {
                                self.handle_err(e);
                            }
                        }
                    }
                }
            }
            WindowEvent::Resized(size) => {
                {
                    let mut hb = self.host.borrow_mut();
                    if size.width > 0 && size.height > 0 {
                        hb.window_px = Some((size.width, size.height));
                    }
                    hb.need_render = true;
                }
            }
            WindowEvent::RedrawRequested => {
                self.render();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.suspended {
            // Activity paused (Android): freeze timers/rendering until
            // `resumed`, but still honour explicit exits (stop_game /
            // System.terminate).
            if self.host.borrow().exit_requested {
                event_loop.exit();
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            return;
        }
        // Apply platform window requests queued by script (`Window.setSize` /
        // `Window.fullScreen`).
        let (req_size, req_fs) = {
            let mut hb = self.host.borrow_mut();
            (hb.request_window_size.take(), hb.request_fullscreen.take())
        };
        if req_size.is_some() || req_fs.is_some() {
            if let Some(win) = &self.os_window {
                if let Some(fs) = req_fs {
                    if fs {
                        let _ = win.set_fullscreen(Some(Fullscreen::Borderless(None)));
                    } else {
                        let _ = win.set_fullscreen(None);
                    }
                }
                if let Some((w, h)) = req_size {
                    if w > 0 && h > 0 {
                        let _ = win.request_inner_size(PhysicalSize::new(w, h));
                    }
                }
            }
        }
        // Drive timers / AsyncTriggers / continuous handlers (event delivery
        // pass), transitions, audio and video.
        let now = self.host.borrow().tick_ms();
        match timer::poll_events(&mut self.vm, now) {
            Ok(true) => self.host.borrow_mut().need_render = true,
            Ok(false) => {
                // Continuous handlers are paced at 60Hz; keep presenting
                // frames at the uncapped render rate while a visible window
                // has active handlers.
                let keep = !self.offscreen && !self.host.borrow().continuous.is_empty();
                if keep {
                    self.host.borrow_mut().need_render = true;
                }
            }
            Err(e) => self.handle_err(e),
        }
        match crate::classes::layer_core::poll_transitions(&mut self.vm, now) {
            Ok(true) => self.host.borrow_mut().need_render = true,
            Ok(false) => {}
            Err(e) => self.handle_err(e),
        }
        if let Err(e) = crate::classes::audio::poll_audio(&mut self.vm, now) {
            self.handle_err(e);
        }
        if let Err(e) = crate::classes::video::poll_video(&mut self.vm, now) {
            self.handle_err(e);
        }

        if let Some(interval) = self.auto_tap_ms {
            let now_inst = Instant::now();
            if now_inst >= self.next_auto_tap {
                self.next_auto_tap = now_inst + Duration::from_millis(interval);
                let (w, h) = self
                    .os_window
                    .as_ref()
                    .map(|win| {
                        let sz = win.inner_size();
                        (sz.width as i64, sz.height as i64)
                    })
                    .unwrap_or((1280, 720));
                // Cycle center / upper-right menu / lower-right skip positions
                // so title menus ("New Game") and movie skips are reachable.
                let step = self.next_auto_tap_step;
                self.next_auto_tap_step = step.wrapping_add(1);
                let (fx, fy) = match step % 6 {
                    0 => (0.85, 0.28),
                    1 => (0.40, 0.51),
                    2 => (0.85, 0.62),
                    3 => (0.56, 0.51),
                    4 => (0.5, 0.55),
                    _ => (0.82, 0.88),
                };
                self.move_pointer((w as f32 * fx) as i64, (h as f32 * fy) as i64);
                self.button_press(0);
                self.button_release(0);
                self.dispatch_key_press(13);
            }
        }
        if let Some(deadline) = self.exit_after {
            if Instant::now() >= deadline {
                if self.last_canvas.is_none() {
                    self.render();
                }
                event_loop.exit();
                return;
            }
        }
        if self.host.borrow().exit_requested {
            if self.last_canvas.is_none() {
                self.render();
            }
            event_loop.exit();
            return;
        }
        let need = self.host.borrow().need_render;
        if need {
            self.host.borrow_mut().need_render = false;
            self.render();
        }
        if self.vm.can_collect_gc()
            && self.vm.arena.len() >= self.gc_last_len.saturating_add(16 * 1024)
            && self.gc_last_collect.elapsed() >= Duration::from_secs(1)
        {
            let mut roots = Vec::new();
            self.host
                .borrow_mut()
                .collect_gc_roots(&self.vm, &mut roots);
            self.vm.collect_garbage(&roots);
            // A full collection already reclaimed every unreachable Timer.
            self.host.borrow_mut().timer_gc_requested = false;
            self.gc_last_len = self.vm.arena.len();
            self.gc_last_collect = Instant::now();
        }
        // Keep waking so interval-0/flush timers and the KAG conductor make
        // progress (SystemWatchTimerTimer equivalent).
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(8),
        ));
    }
}

#[allow(dead_code)]
fn _touch_layer_state(vm: &Vm, id: ObjId) -> bool {
    vm.native_state::<LayerState>(id).is_ok()
}
