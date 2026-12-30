//! Engine host state shared between native classes and the app loop.
//!
//! `tjs2::Vm` owns a `HostHandle` in its opaque host slot. Native classes
//! clone the handle and borrow the state only for the duration of a single
//! inspection so it is never held across a script callback.

use std::cell::{Ref, RefCell, RefMut};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use crate::util::Instant;

use tjs2::{ObjId, Value, Vm};

use crate::filesystem::StorageManager;
use crate::main::plugin::{LoadedPlugin, TransitionProvider};
use crate::media::font::LoadedFont;

#[derive(Clone)]
pub struct HostHandle(Rc<RefCell<Host>>);

impl tjs2::NativeState for HostHandle {}

impl HostHandle {
    pub fn new(host: Host) -> Self {
        HostHandle(Rc::new(RefCell::new(host)))
    }
    pub fn borrow(&self) -> Ref<'_, Host> {
        self.0.borrow()
    }
    pub fn borrow_mut(&self) -> RefMut<'_, Host> {
        self.0.borrow_mut()
    }
}

pub struct Host {
    pub storage: StorageManager,
    pub started: Instant,
    pub exit_requested: bool,
    /// Reference `TVPStartupSuccess`: false until `startup.tjs` has finished
    /// executing. `System.exit` / `System.terminate` are no-ops while false
    /// (FHA's startup.tjs calls `System.exit()` when `-debugwin` is absent).
    pub startup_success: bool,
    pub close_requested: bool,
    pub event_disabled: bool,
    pub exception_handler: Value,
    pub args: HashMap<String, String>,
    pub title: String,
    pub os_name: String,
    pub platform_name: String,
    pub version_string: String,
    pub fonts: Vec<LoadedFont>,
    /// Face names already attempted by `ensure_face_loaded`; failed lookups
    /// are cached so repeated text measuring does not rescan system fonts.
    /// Cleared whenever a new font face is added.
    pub font_faces_missing: HashSet<String>,
    /// Pre-rendered fonts mapped via `Font.mapPrerenderedFont`.
    pub prerendered_fonts: HashMap<
        crate::media::font::prerender::PrerenderKey,
        Rc<crate::media::font::prerender::PrerenderFont>,
    >,
    pub default_face: Option<String>,
    pub windows: Vec<ObjId>,
    pub active_window: Option<ObjId>,
    pub layers: Vec<ObjId>,
    pub main_window: Option<ObjId>,
    pub input_queue: VecDeque<crate::main::input::QueuedInput>,
    pub presenter: Option<Box<dyn FnMut(u32, u32, &[u8])>>,
    pub hwnd: Option<isize>,
    /// Actual OS window client size in physical pixels; `None` before the
    /// window exists (headless/harness); presentation and input mapping
    /// fall back to the main window canvas size in that case.
    pub window_px: Option<(u32, u32)>,
    /// Pending platform window requests from script (`Window.setSize`,
    /// `Window.fullScreen`), applied by the event loop.
    pub request_window_size: Option<(u32, u32)>,
    pub request_fullscreen: Option<bool>,
    pub modal_os_state: Option<crate::main::input::OsModalState>,
    /// Embedded session input state (modifiers / buttons / active touch),
    /// shared between `EmbeddedGame` and the nested modal-loop input pump.
    pub embed_input: crate::main::embed::EmbedInputState,
    /// Host input pump invoked on every iteration of a nested modal loop
    /// (`Window.showModal`), so an embedding host can dispatch queued input
    /// while its session driver is blocked in script code.
    pub modal_pump: Option<Box<dyn FnMut(&mut tjs2::Vm)>>,
    pub terminating: bool,
    /// Last frame saved by `AutoTest.capture` (RGBA), for checksum/brightness.
    pub last_capture: Option<(u32, u32, Vec<u8>)>,
    /// Presented frame counter (`AutoTest.frame` / `TVPAutoTestFrameCount`).
    pub frame_count: u64,
    /// Last error reported by the automation bridge (`AutoTest.lastError`).
    pub autotest_last_error: String,
    pub timers: Vec<ObjId>,
    /// Set when a Timer is constructed so the next idle poll can collect
    /// timers that lost their last script reference.
    pub timer_gc_requested: bool,
    /// Extra script values held by native code (e.g. plugin callbacks) that
    /// must stay alive across arena GC cycles.
    pub extra_gc_roots: Vec<Value>,
    pub async_triggers: Vec<ObjId>,
    pub continuous: Vec<Value>,
    pub key_state: HashMap<i64, bool>,
    pub clipboard: String,
    pub clipboard_has_text: bool,
    pub dirty: bool,
    pub screen_width: i64,
    pub screen_height: i64,
    pub desktop_width: i64,
    pub desktop_height: i64,
    pub desktop_left: i64,
    pub desktop_top: i64,
    pub debug_console: Value,
    pub debug_controller: Value,
    pub log_location: String,
    pub graphics_cache_limit: i64,
    pub app_locks: HashSet<String>,
    pub need_render: bool,
    pub last_input_event: bool,
    pub mouse_x: i64,
    pub mouse_y: i64,
    pub hovered_layer: Option<ObjId>,
    pub audio: crate::media::audio_engine::AudioEngine,
    pub audio_global_volume: i64,
    pub audio_global_focus_mode: i64,
    pub audio_focus_muted: bool,
    pub audio_mute_volume: i64,
    pub audio_last_poll: Instant,
    pub sound_buffers: Vec<ObjId>,
    pub phase_vocoders:
        HashMap<i64, Arc<std::sync::Mutex<crate::media::phase_vocoder::PhaseVocoderParams>>>,
    pub next_phase_vocoder_handle: i64,
    pub scripts_eval_error_log: bool,
    pub overlays: Vec<ObjId>,
    pub font_rasterizer: i64,
    pub fonts_initialized: bool,
    pub project_font_loaded: bool,
    pub key_async_pressed: HashSet<i64>,
    pub exit_code: i32,
    pub log_lines: Vec<String>,
    pub important_logs: String,
    pub log_handlers: Vec<Value>,
    pub logging_to_file: bool,
    pub log_to_file_on_error: bool,
    pub clear_log_file_on_error: bool,
    pub log_file_path: Option<std::path::PathBuf>,
    pub version_information: String,
    pub exit_on_window_close: bool,
    pub exit_on_no_window_startup: bool,
    pub draw_thread_num: i64,
    pub processor_num: i64,
    pub messages: HashMap<String, String>,
    pub events: crate::main::events::EventSystem,
    pub in_notifying_cursor_hint: bool,
    /// Transition handler providers (core defaults + linked plugins).
    pub transition_providers: HashMap<String, Arc<dyn TransitionProvider>>,
    /// Plugins linked through `Plugins.link`, keyed by lower-cased module name.
    pub loaded_plugins: BTreeMap<String, LoadedPlugin>,
    /// Virtual storage media registered by plugins (`var://`, ...).
    pub storage_media: Vec<Arc<dyn crate::main::plugin::StorageMedia>>,
}

impl Host {
    pub fn new(storage: StorageManager, data_path: String, silent: bool) -> Self {
        let base = storage.base_dir_str.clone();
        let transition_providers = crate::render::transitions::core_transition_providers()
            .into_iter()
            .map(|p| (p.name().to_string(), p))
            .collect();
        Host {
            storage,
            started: Instant::now(),
            exit_requested: false,
            startup_success: false,
            close_requested: false,
            event_disabled: false,
            exception_handler: Value::Void,
            args: HashMap::new(),
            title: "kirikiri".to_string(),
            os_name: "Windows_NT".to_string(),
            platform_name: "Win32".to_string(),
            version_string: "Kirilume 0.1.0".to_string(),
            fonts: Vec::new(),
            font_faces_missing: HashSet::new(),
            prerendered_fonts: HashMap::new(),
            default_face: None,
            windows: Vec::new(),
            active_window: None,
            layers: Vec::new(),
            main_window: None,
            input_queue: VecDeque::new(),
            presenter: None,
            hwnd: None,
            window_px: None,
            request_window_size: None,
            request_fullscreen: None,
            modal_os_state: None,
            embed_input: Default::default(),
            modal_pump: None,
            terminating: false,
            last_capture: None,
            frame_count: 0,
            autotest_last_error: String::new(),
            timers: Vec::new(),
            timer_gc_requested: false,
            extra_gc_roots: Vec::new(),
            async_triggers: Vec::new(),
            continuous: Vec::new(),
            key_state: HashMap::new(),
            clipboard: String::new(),
            clipboard_has_text: false,
            dirty: true,
            screen_width: 640,
            screen_height: 480,
            desktop_width: 1024,
            desktop_height: 768,
            desktop_left: 0,
            desktop_top: 0,
            debug_console: Value::Void,
            debug_controller: Value::Void,
            log_location: base.clone(),
            graphics_cache_limit: 64 * 1024 * 1024,
            app_locks: HashSet::new(),
            need_render: true,
            last_input_event: false,
            mouse_x: 0,
            mouse_y: 0,
            hovered_layer: None,
            audio: if silent {
                crate::media::audio_engine::AudioEngine::new_silent()
            } else {
                crate::media::audio_engine::AudioEngine::new()
            },
            audio_global_volume: 100000,
            audio_global_focus_mode: 0,
            audio_focus_muted: false,
            audio_mute_volume: 0,
            audio_last_poll: Instant::now(),
            sound_buffers: Vec::new(),
            phase_vocoders: HashMap::new(),
            next_phase_vocoder_handle: 0x100000,
            scripts_eval_error_log: true,
            overlays: Vec::new(),
            font_rasterizer: 0,
            fonts_initialized: false,
            project_font_loaded: false,
            key_async_pressed: HashSet::new(),
            exit_code: 0,
            log_lines: Vec::new(),
            important_logs: String::new(),
            log_handlers: Vec::new(),
            logging_to_file: false,
            log_to_file_on_error: false,
            clear_log_file_on_error: false,
            log_file_path: None,
            version_information: "Kirikiri Kirilume 0.1.0".to_string(),
            exit_on_window_close: true,
            exit_on_no_window_startup: true,
            draw_thread_num: 4,
            processor_num: std::thread::available_parallelism().map(|n| n.get() as i64).unwrap_or(1),
            messages: HashMap::new(),
            events: crate::main::events::EventSystem::default(),
            in_notifying_cursor_hint: false,
            transition_providers,
            loaded_plugins: BTreeMap::new(),
            storage_media: Vec::new(),
        }
        .with_data_path(data_path)
    }

    fn with_data_path(self, _data_path: String) -> Self {
        self
    }

    pub fn tick_ms(&self) -> i64 {
        self.started.elapsed().as_millis() as i64
    }

    /// Collect every object reference held by engine state outside the VM
    /// (host lists, pending events/input, callbacks) for the arena GC.
    /// Invalidated entries are pruned from the host tables while scanning.
    pub fn collect_gc_roots(&mut self, vm: &Vm, out: &mut Vec<ObjId>) {
        let alive = |id: ObjId| -> bool {
            vm.arena
                .get(id)
                .map(|o| !o.invalidated)
                .unwrap_or(false)
        };
        self.windows.retain(|id| alive(*id));
        out.extend(self.windows.iter().copied());
        if let Some(id) = self.active_window.take() {
            if alive(id) {
                self.active_window = Some(id);
                out.push(id);
            }
        }
        if let Some(id) = self.main_window.take() {
            if alive(id) {
                self.main_window = Some(id);
                out.push(id);
            }
        }
        if let Some(id) = self.hovered_layer.take() {
            if alive(id) {
                self.hovered_layer = Some(id);
                out.push(id);
            }
        }
        self.layers.retain(|id| alive(*id));
        // Layers are owned by the script/window tree; keep the host list only
        // as an iteration cache (do not root every constructed layer).
        self.overlays.retain(|id| alive(*id));
        out.extend(self.overlays.iter().copied());
        // Timers are owned by script references (like the reference engine's
        // refcounted Timer); keep the host list only as a polling cache so
        // unreferenced timers can be collected and stop firing.
        self.timers.retain(|id| alive(*id));
        self.async_triggers.retain(|id| alive(*id));
        out.extend(self.async_triggers.iter().copied());
        self.sound_buffers.retain(|id| alive(*id));
        // Sound buffers are owned by the script (BGM/SE/Voice objects); keep
        // the host list only as a polling cache, like layers.

        push_value_obj(&self.exception_handler, out);
        push_value_obj(&self.debug_console, out);
        push_value_obj(&self.debug_controller, out);
        for v in &self.continuous {
            push_value_obj(v, out);
        }
        for v in &self.extra_gc_roots {
            push_value_obj(v, out);
        }
        for v in &self.log_handlers {
            push_value_obj(v, out);
        }
        for ev in &self.events.queue {
            if let Some(id) = ev.source {
                out.push(id);
            }
            if let Some(id) = ev.target {
                out.push(id);
            }
            for arg in &ev.args {
                push_value_obj(arg, out);
            }
        }
        for q in &self.input_queue {
            out.push(q.target());
        }
    }
}

fn push_value_obj(v: &Value, out: &mut Vec<ObjId>) {
    if let Value::Object(id) = v {
        out.push(*id);
    }
}

/// Fetch the host handle stored in a VM (if any).
pub fn host_handle(vm: &tjs2::Vm) -> Option<HostHandle> {
    vm.host::<HostHandle>().cloned()
}

/// Present a completed host frame through the registered window backend.
pub fn present_frame(vm: &mut tjs2::Vm, w: u32, h: u32, pixels: &[u8]) -> bool {
    let Some(handle) = host_handle(vm) else {
        return false;
    };
    let mut hb = handle.borrow_mut();
    if let Some(mut f) = hb.presenter.take() {
        f(w, h, pixels);
        hb.presenter = Some(f);
        true
    } else {
        false
    }
}

/// Convenience helpers for native class implementations.
pub fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Void)
}

pub fn arg_i64(args: &[Value], i: usize) -> i64 {
    args.get(i).map(tjs2::ops::to_integer).unwrap_or(0)
}

pub fn arg_f64(args: &[Value], i: usize) -> f64 {
    args.get(i).map(tjs2::ops::to_real).unwrap_or(0.0)
}

pub fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i).map(tjs2::ops::to_string).unwrap_or_default()
}

pub fn arg_bool(args: &[Value], i: usize) -> bool {
    args.get(i).map(tjs2::ops::truthy).unwrap_or(false)
}
