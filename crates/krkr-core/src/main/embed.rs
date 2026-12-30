//! Embedded engine session for hosts that own the process' winit event loop
//! (the egui/eframe launcher).
//!
//! winit allows only one `EventLoop` per process, so an embedding host cannot
//! let the engine create its own loop. [`EmbeddedGame`] boots a game (VM +
//! host state, including the startup script) and is then driven manually by
//! the host: forward input, call [`EmbeddedGame::tick`] regularly (timers,
//! transitions, audio/video polling) and upload the RGBA canvas returned by
//! [`EmbeddedGame::render_rgba`] into the host UI. Host-provided dialogs and
//! menus work through the regular [`crate::main::host_ui`] hooks, called on
//! whatever thread drives the session (run the session on a worker thread so
//! blocking modal hooks never stall the UI thread).
//!
//! The same input logic also exists as free functions taking `&mut Vm`
//! (`pointer_move`, `pointer_button`, `wheel`, `key_*`, `touch`, ...) so a
//! nested modal loop (`Window.showModal`) can pump host input while the
//! session driver is blocked inside a script call: the host installs a
//! *modal input pump* via [`set_modal_pump`] and a frame *presenter* via
//! [`set_presenter`].

use std::path::Path;
use std::time::Duration;

use crate::main::boot::{boot_vm_with_vfs, handle_script_error, silent_env};
use crate::util::Instant;

use tjs2::{ObjId, Value, Vm};

use crate::classes::layer_core;
use crate::classes::layer_input as li;
use crate::classes::window::WindowState;
use crate::main::host::host_handle;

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

/// Touch phase for [`EmbeddedGame::touch`] / [`touch`] (mirrors winit's
/// `TouchPhase`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchKind {
    Started,
    Moved,
    Ended,
    Cancelled,
}

/// Input state shared by the session driver and the modal-loop input pump
/// (stored in [`crate::main::host::Host::embed_input`]).
#[derive(Clone, Debug)]
pub struct EmbedInputState {
    mods: i64,
    mouse_left: bool,
    mouse_right: bool,
    mouse_middle: bool,
    /// Finger id currently mapped to the left mouse button (touch devices).
    active_touch: Option<u64>,
    /// Every finger currently down; a third simultaneous touch opens the
    /// in-game menu.
    touch_ids: Vec<u64>,
    active: bool,
}

impl Default for EmbedInputState {
    fn default() -> Self {
        Self {
            mods: 0,
            mouse_left: false,
            mouse_right: false,
            mouse_middle: false,
            active_touch: None,
            touch_ids: Vec::new(),
            active: true,
        }
    }
}

fn handle_err(vm: &mut Vm, err: tjs2::TjsThrow) {
    if let Some(h) = host_handle(vm) {
        handle_script_error(vm, &h, err);
    }
}

fn shift_flags(vm: &Vm, repeat: bool) -> i64 {
    let mut s = 0;
    if let Some(h) = host_handle(vm) {
        let hb = h.borrow();
        let st = &hb.embed_input;
        s = st.mods & (SS_SHIFT | SS_ALT | SS_CTRL);
        if st.mouse_left {
            s |= SS_LEFT;
        }
        if st.mouse_right {
            s |= SS_RIGHT;
        }
        if st.mouse_middle {
            s |= SS_MIDDLE;
        }
    }
    if repeat {
        s |= SS_REPEAT;
    }
    s
}

fn invoke_window_on(vm: &mut Vm, win: ObjId, name: &str, args: Vec<Value>) {
    if vm.arena.get(win).is_none() {
        return;
    }
    let visible = vm
        .native_state::<WindowState>(win)
        .map(|ws| ws.visible)
        .unwrap_or(true);
    if !visible {
        return;
    }
    if let Err(e) = vm.invoke_member(win, name, args) {
        handle_err(vm, e);
    }
}

fn invoke_window(vm: &mut Vm, name: &str, args: Vec<Value>) {
    if let Some(win) = layer_core::active_window_id(vm) {
        invoke_window_on(vm, win, name, args);
    }
}

fn release_pointer_silently(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.embed_input.mouse_left = false;
        hb.key_state.remove(&VK_LBUTTON);
    }
}

// ---- input (canvas pixel coordinates), usable with any `&mut Vm` ----

pub fn pointer_move(vm: &mut Vm, x: i64, y: i64) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.mouse_x = x;
        hb.mouse_y = y;
    }
    let shift = shift_flags(vm, false);
    if let Some((win, lx, ly)) = layer_core::active_window_point(vm, x, y) {
        invoke_window_on(
            vm,
            win,
            "onMouseMove",
            vec![Value::Integer(lx), Value::Integer(ly), Value::Integer(shift)],
        );
        if let Err(e) = li::fire_mouse_move(vm, win, lx, ly, shift) {
            handle_err(vm, e);
        }
    }
}

pub fn pointer_button(vm: &mut Vm, mb: i64, pressed: bool) {
    pointer_button_ex(vm, mb, pressed, true);
}

/// Button press/release. `click` selects whether a left-button release
/// synthesizes the click event (`onClick` / layer click); drag gestures pass
/// `false` so finishing a drag does not also trigger a click.
pub fn pointer_button_ex(vm: &mut Vm, mb: i64, pressed: bool, click: bool) {
    if pressed {
        button_press(vm, mb);
    } else {
        button_release(vm, mb, click);
    }
}

fn button_press(vm: &mut Vm, mb: i64) {
    let (x, y) = match host_handle(vm) {
        Some(h) => {
            let hb = h.borrow();
            (hb.mouse_x, hb.mouse_y)
        }
        None => (0, 0),
    };
    let mapped = layer_core::active_window_point(vm, x, y);
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        match mb {
            0 => hb.embed_input.mouse_left = true,
            1 => hb.embed_input.mouse_right = true,
            2 => hb.embed_input.mouse_middle = true,
            _ => {}
        }
        let vk = match mb {
            0 => VK_LBUTTON,
            1 => VK_RBUTTON,
            2 => VK_MBUTTON,
            _ => 0,
        };
        if vk != 0 {
            hb.key_state.insert(vk, true);
            hb.key_async_pressed.insert(vk);
        }
    }
    let shift = shift_flags(vm, false);
    if let Some((win, lx, ly)) = mapped {
        invoke_window_on(
            vm,
            win,
            "onMouseDown",
            vec![
                Value::Integer(lx),
                Value::Integer(ly),
                Value::Integer(mb),
                Value::Integer(shift),
            ],
        );
        if let Err(e) = li::fire_mouse_down(vm, win, lx, ly, mb, shift) {
            handle_err(vm, e);
        }
    }
}

fn button_release(vm: &mut Vm, mb: i64, generate_click: bool) {
    let (x, y) = match host_handle(vm) {
        Some(h) => {
            let hb = h.borrow();
            (hb.mouse_x, hb.mouse_y)
        }
        None => (0, 0),
    };
    let mapped = layer_core::active_window_point(vm, x, y);
    if mb == 0 && generate_click {
        if let Some((win, lx, ly)) = mapped {
            invoke_window_on(
                vm,
                win,
                "onClick",
                vec![Value::Integer(lx), Value::Integer(ly)],
            );
            if let Err(e) = li::fire_click(vm, win, lx, ly) {
                handle_err(vm, e);
            }
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        match mb {
            0 => hb.embed_input.mouse_left = false,
            1 => hb.embed_input.mouse_right = false,
            2 => hb.embed_input.mouse_middle = false,
            _ => {}
        }
        let vk = match mb {
            0 => VK_LBUTTON,
            1 => VK_RBUTTON,
            2 => VK_MBUTTON,
            _ => 0,
        };
        if vk != 0 {
            hb.key_state.remove(&vk);
        }
    }
    let shift = shift_flags(vm, false);
    if let Some((win, lx, ly)) = mapped {
        invoke_window_on(
            vm,
            win,
            "onMouseUp",
            vec![
                Value::Integer(lx),
                Value::Integer(ly),
                Value::Integer(mb),
                Value::Integer(shift),
            ],
        );
        if let Err(e) = li::fire_mouse_up(vm, win, lx, ly, mb, shift) {
            handle_err(vm, e);
        }
    }
}

pub fn wheel(vm: &mut Vm, delta: i64) {
    let (x, y) = match host_handle(vm) {
        Some(h) => {
            let hb = h.borrow();
            (hb.mouse_x, hb.mouse_y)
        }
        None => (0, 0),
    };
    let shift = shift_flags(vm, false);
    if let Some((win, lx, ly)) = layer_core::active_window_point(vm, x, y) {
        invoke_window_on(
            vm,
            win,
            "onMouseWheel",
            vec![
                Value::Integer(shift),
                Value::Integer(delta),
                Value::Integer(lx),
                Value::Integer(ly),
            ],
        );
        if let Err(e) = li::fire_mouse_wheel(vm, win, shift, delta, lx, ly) {
            handle_err(vm, e);
        }
    }
}

/// Key down. Plain F1 opens the active window's root menu (`Window.menu`)
/// like the desktop winit host (consumed, not forwarded to the game).
pub fn key_down(vm: &mut Vm, key: i64, repeat: bool) {
    if !repeat && key == 112 {
        let mods = host_handle(vm)
            .map(|h| h.borrow().embed_input.mods)
            .unwrap_or(0);
        if mods == 0 {
            if let Err(e) = crate::classes::menu::invoke_active_window_menu(vm, 0, 0) {
                handle_err(vm, e);
            }
            return;
        }
    }
    let shift = shift_flags(vm, repeat);
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.key_state.insert(key, true);
        hb.key_async_pressed.insert(key);
    }
    invoke_window(
        vm,
        "onKeyDown",
        vec![Value::Integer(key), Value::Integer(shift)],
    );
    if let Some(win) = layer_core::active_window_id(vm) {
        if let Err(e) = li::fire_key_down(vm, win, key, shift) {
            handle_err(vm, e);
        }
    }
}

pub fn key_up(vm: &mut Vm, key: i64) {
    let shift = shift_flags(vm, false);
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().key_state.remove(&key);
    }
    invoke_window(vm, "onKeyUp", vec![Value::Integer(key), Value::Integer(shift)]);
    if let Some(win) = layer_core::active_window_id(vm) {
        if let Err(e) = li::fire_key_up(vm, win, key, shift) {
            handle_err(vm, e);
        }
    }
}

/// Window-level `onKeyPress` + layer `PrimaryKeyPress` (text input code
/// point: ASCII / character code).
pub fn key_press(vm: &mut Vm, code: i64) {
    let Some(win) = layer_core::active_window_id(vm) else {
        return;
    };
    let visible = vm
        .native_state::<WindowState>(win)
        .map(|ws| ws.visible)
        .unwrap_or(true);
    if !visible {
        return;
    }
    let use_mouse_key = vm
        .native_state::<WindowState>(win)
        .map(|ws| ws.use_mouse_key)
        .unwrap_or(false);
    if use_mouse_key && (code == 0x1b || code == 13 || code == 32) {
        return;
    }
    let ch = char::from_u32(code as u32)
        .map(|c| c.to_string())
        .unwrap_or_default();
    if let Err(e) = vm.invoke_member(win, "onKeyPress", vec![Value::string(ch)]) {
        handle_err(vm, e);
    }
    if let Err(e) = li::fire_key_press(vm, win, code) {
        handle_err(vm, e);
    }
}

/// Keyboard modifier state (egui `Modifiers` mapped by the host).
///
/// egui never reports modifier keys as `Key` events, so hosts that drive an
/// [`EmbeddedGame`] (or the modal input pump) would otherwise never deliver
/// `onKeyDown`/`onKeyUp` for Shift/Ctrl/Alt nor record them in `key_state`.
/// The standalone winit host does dispatch them (`map_key` maps them to
/// 16/17/18); synthesize the same transitions here so KAG's
/// `key == VK_CONTROL && getKeyState(VK_CONTROL)` skip logic (and any other
/// modifier-key binding) behaves identically in both hosts.
pub fn set_modifiers(vm: &mut Vm, shift: bool, ctrl: bool, alt: bool) {
    let mut m = 0;
    if shift {
        m |= SS_SHIFT;
    }
    if ctrl {
        m |= SS_CTRL;
    }
    if alt {
        m |= SS_ALT;
    }
    let prev = match host_handle(vm) {
        Some(h) => {
            let mut hb = h.borrow_mut();
            let prev = hb.embed_input.mods;
            hb.embed_input.mods = m;
            prev
        }
        None => return,
    };
    for (bit, vk) in [(SS_SHIFT, 16), (SS_CTRL, 17), (SS_ALT, 18)] {
        let was = prev & bit != 0;
        let now = m & bit != 0;
        if now && !was {
            key_down(vm, vk, false);
        } else if !now && was {
            key_up(vm, vk);
        }
    }
}

/// Raw touch (maps the primary finger to the left button like the winit
/// host; three fingers at once open the in-game menu).
pub fn touch(vm: &mut Vm, id: u64, kind: TouchKind, x: i64, y: i64) {
    match kind {
        TouchKind::Started => {
            let (count, active) = match host_handle(vm) {
                Some(h) => {
                    let mut hb = h.borrow_mut();
                    let st = &mut hb.embed_input;
                    if !st.touch_ids.contains(&id) {
                        st.touch_ids.push(id);
                    }
                    (st.touch_ids.len(), st.active_touch)
                }
                None => return,
            };
            if count >= 3 {
                if active.is_some() {
                    if let Some(h) = host_handle(vm) {
                        h.borrow_mut().embed_input.active_touch = None;
                    }
                    release_pointer_silently(vm);
                }
                if let Some(h) = host_handle(vm) {
                    h.borrow_mut().embed_input.touch_ids.clear();
                }
                if let Err(e) = crate::classes::menu::invoke_active_window_menu(vm, x, y) {
                    handle_err(vm, e);
                }
            } else if active.is_none() && count == 1 {
                if let Some(h) = host_handle(vm) {
                    h.borrow_mut().embed_input.active_touch = Some(id);
                }
                pointer_move(vm, x, y);
                button_press(vm, 0);
            }
        }
        TouchKind::Moved => {
            let active = host_handle(vm).map(|h| h.borrow().embed_input.active_touch);
            if active == Some(Some(id)) {
                pointer_move(vm, x, y);
            }
        }
        TouchKind::Ended | TouchKind::Cancelled => {
            let was_active = host_handle(vm)
                .map(|h| {
                    let mut hb = h.borrow_mut();
                    let st = &mut hb.embed_input;
                    st.touch_ids.retain(|t| *t != id);
                    if st.active_touch == Some(id) {
                        st.active_touch = None;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if was_active {
                button_release(vm, 0, true);
            }
        }
    }
}

/// Focus changes (`onActivate` / `onDeactivate`, audio focus muting).
pub fn set_active(vm: &mut Vm, active: bool) {
    match host_handle(vm) {
        Some(h) => {
            let mut hb = h.borrow_mut();
            if hb.embed_input.active == active {
                return;
            }
            hb.embed_input.active = active;
        }
        None => return,
    }
    if let Some(win) = layer_core::active_window_id(vm)
        .or_else(|| host_handle(vm).and_then(|h| h.borrow().main_window))
    {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(win) {
            ws.active = active;
        }
        let name = if active { "onActivate" } else { "onDeactivate" };
        if vm.has_member(win, name).unwrap_or(false) {
            if let Err(e) = vm.invoke_member(win, name, Vec::new()) {
                handle_err(vm, e);
            }
        }
    }
    let sys_name = if active { "onActivate" } else { "onDeactivate" };
    if let Value::Object(sys) = vm.get_global("System") {
        if let Ok(f) = vm.get_property(sys, sys_name) {
            if !f.is_void() {
                if let Err(e) = vm.call_value(f, None, Vec::new()) {
                    handle_err(vm, e);
                }
            }
        }
    }
    if let Some(h) = host_handle(vm) {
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

/// Show the active window's root `Window.menu` tree (host-triggered
/// in-game menu).
pub fn show_window_menu(vm: &mut Vm) {
    if let Err(e) = crate::classes::menu::invoke_active_window_menu(vm, 0, 0) {
        handle_err(vm, e);
    }
}

/// Stop the game (same shutdown path as `System.terminate`: close-query the
/// main window, then exit on the next tick / modal-loop iteration).
pub fn request_stop(vm: &mut Vm) {
    crate::classes::window::initiate_termination(vm);
}

/// True once the game asked to exit (`System.exit` / `terminate` / stop).
pub fn exit_requested(vm: &Vm) -> bool {
    host_handle(vm)
        .map(|h| h.borrow().exit_requested)
        .unwrap_or(false)
}

/// Install the presenter used by nested modal loops (`Window.showModal`):
/// called with every rendered modal frame while the session driver is
/// blocked inside a script call.
pub fn set_presenter(vm: &mut Vm, f: impl FnMut(u32, u32, &[u8]) + 'static) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().presenter = Some(Box::new(f));
    }
}

/// Install the host input pump called on every iteration of a nested modal
/// loop (`Window.showModal`). The pump receives the VM so it can dispatch
/// queued host input (`pointer_move` / `pointer_button` / `key_*` / `touch`).
pub fn set_modal_pump(vm: &mut Vm, f: impl FnMut(&mut Vm) + 'static) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().modal_pump = Some(Box::new(f));
    }
}

/// A booted game session driven by the host's own event loop.
pub struct EmbeddedGame {
    vm: Vm,
    gc_last_len: usize,
    gc_last_collect: Instant,
    /// Frame counter (incremented by `render_rgba`).
    pub frame_count: u64,
    last_frame: Option<(u32, u32, Vec<u8>)>,
    /// GPU capture in flight started by the previous pipelined render call.
    #[cfg(not(target_arch = "wasm32"))]
    pending_capture: Option<crate::render::wgpu_ctx::PendingReadback>,
    /// Consecutive pipelined calls without a state change (stops the pipeline
    /// once the scene is idle).
    #[cfg(not(target_arch = "wasm32"))]
    pipeline_idle: u8,
}

impl EmbeddedGame {
    /// Boot a game (storage + VM + startup script / plugins). Runs on the
    /// caller's thread; host-UI hooks called during startup execute there.
    pub fn boot(data_path: &Path) -> Result<Self, String> {
        Self::boot_with(data_path, |_| {})
    }

    /// Like [`Self::boot`], but runs `pre_startup` on the fresh VM before
    /// `patch.tjs` / `startup.tjs` execute — the launcher installs its frame
    /// presenter and modal input pump here so modal windows shown during
    /// startup also work.
    pub fn boot_with(
        data_path: &Path,
        pre_startup: impl FnOnce(&mut Vm),
    ) -> Result<Self, String> {
        let silent = silent_env();
        let mut pre = Some(pre_startup);
        let (vm, _host) = {
            let mut hook = |vm: &mut Vm| {
                if let Some(f) = pre.take() {
                    f(vm);
                }
            };
            boot_vm_with_vfs(data_path, silent, Some(&mut hook), None)?
        };
        Ok(Self {
            vm,
            gc_last_len: 0,
            gc_last_collect: Instant::now(),
            frame_count: 0,
            last_frame: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_capture: None,
            #[cfg(not(target_arch = "wasm32"))]
            pipeline_idle: 0,
        })
    }

    /// Boot a game on a custom [`Vfs`](crate::filesystem::vfs::Vfs) storage
    /// backend (the wasm/web host boots on OPFS this way).
    pub fn boot_on_vfs(
        data_path: &Path,
        vfs: std::sync::Arc<dyn crate::filesystem::vfs::Vfs>,
    ) -> Result<Self, String> {
        let (vm, _host) = boot_vm_with_vfs(data_path, silent_env(), None, Some(vfs))?;
        Ok(Self {
            vm,
            gc_last_len: 0,
            gc_last_collect: Instant::now(),
            frame_count: 0,
            last_frame: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_capture: None,
            #[cfg(not(target_arch = "wasm32"))]
            pipeline_idle: 0,
        })
    }

    /// Install the presenter used by nested modal loops (`Window.showModal`).
    pub fn set_presenter(&mut self, f: impl FnMut(u32, u32, &[u8]) + 'static) {
        set_presenter(&mut self.vm, f);
    }

    /// Install the host input pump invoked while a nested modal loop runs.
    pub fn set_modal_pump(&mut self, f: impl FnMut(&mut Vm) + 'static) {
        set_modal_pump(&mut self.vm, f);
    }

    /// True once the game asked to exit (`System.exit` / `terminate` /
    /// [`Self::request_stop`]).
    pub fn exit_requested(&self) -> bool {
        exit_requested(&self.vm)
    }

    /// Stop the game (same shutdown path as `System.terminate`: close-query
    /// the main window, then exit on the next `tick`).
    pub fn request_stop(&mut self) {
        request_stop(&mut self.vm);
    }

    /// Keyboard modifier state (egui `Modifiers` mapped by the host).
    pub fn set_modifiers(&mut self, shift: bool, ctrl: bool, alt: bool) {
        set_modifiers(&mut self.vm, shift, ctrl, alt);
    }

    // ---- input (canvas pixel coordinates) ----

    pub fn pointer_move(&mut self, x: i64, y: i64) {
        pointer_move(&mut self.vm, x, y);
    }

    pub fn pointer_button(&mut self, mb: i64, pressed: bool) {
        pointer_button(&mut self.vm, mb, pressed);
    }

    /// Button press/release with an explicit click-on-release flag.
    pub fn pointer_button_ex(&mut self, mb: i64, pressed: bool, click: bool) {
        pointer_button_ex(&mut self.vm, mb, pressed, click);
    }

    pub fn wheel(&mut self, delta: i64) {
        wheel(&mut self.vm, delta);
    }

    pub fn key_down(&mut self, key: i64, repeat: bool) {
        key_down(&mut self.vm, key, repeat);
    }

    pub fn key_up(&mut self, key: i64) {
        key_up(&mut self.vm, key);
    }

    pub fn key_press(&mut self, code: i64) {
        key_press(&mut self.vm, code);
    }

    /// Raw touch (maps the primary finger to the left button like the winit
    /// host; three fingers at once open the in-game menu).
    pub fn touch(&mut self, id: u64, kind: TouchKind, x: i64, y: i64) {
        touch(&mut self.vm, id, kind, x, y);
    }

    /// Focus changes (`onActivate` / `onDeactivate`, audio focus muting).
    pub fn set_active(&mut self, active: bool) {
        set_active(&mut self.vm, active);
    }

    /// Show the active window's root `Window.menu` tree (host-triggered
    /// in-game menu).
    pub fn show_window_menu(&mut self) {
        show_window_menu(&mut self.vm);
    }

    /// Advance timers / transitions / audio / video and collect garbage.
    /// Returns `true` when the host should re-render the canvas.
    pub fn tick(&mut self) -> bool {
        let Some(host) = host_handle(&self.vm) else {
            return false;
        };
        let now = host.borrow().tick_ms();
        let mut dirty = host.borrow().need_render;
        match crate::classes::timer::poll_events(&mut self.vm, now) {
            Ok(true) => dirty = true,
            Ok(false) => {}
            Err(e) => handle_err(&mut self.vm, e),
        }
        match layer_core::poll_transitions(&mut self.vm, now) {
            Ok(true) => dirty = true,
            Ok(false) => {}
            Err(e) => handle_err(&mut self.vm, e),
        }
        if let Err(e) = crate::classes::audio::poll_audio(&mut self.vm, now) {
            handle_err(&mut self.vm, e);
        }
        if let Err(e) = crate::classes::video::poll_video(&mut self.vm, now) {
            handle_err(&mut self.vm, e);
        }
        if host.borrow().exit_requested {
            return true;
        }
        if self.vm.can_collect_gc()
            && self.vm.arena.len() >= self.gc_last_len.saturating_add(16 * 1024)
            && self.gc_last_collect.elapsed() >= Duration::from_secs(1)
        {
            let mut roots = Vec::new();
            host.borrow_mut().collect_gc_roots(&self.vm, &mut roots);
            self.vm.collect_garbage(&roots);
            // A full collection already reclaimed every unreachable Timer.
            host.borrow_mut().timer_gc_requested = false;
            self.gc_last_len = self.vm.arena.len();
            self.gc_last_collect = Instant::now();
        }
        dirty
    }

    /// wasm: render like [`Self::render_rgba`], but use the async GPU path
    /// (WebGPU layer renderer / plugin GPU capture) when a host has been
    /// initialised; falls back to the software compositor otherwise.
    #[cfg(target_arch = "wasm32")]
    pub async fn render_rgba_async(&mut self, force: bool) -> (u32, u32, Vec<u8>) {
        if !force {
            if let Some(frame) = &self.last_frame {
                return frame.clone();
            }
        }
        if host_handle(&self.vm).is_none() {
            return (1, 1, vec![0, 0, 0, 0]);
        }
        if let Some(host) = host_handle(&self.vm) {
            host.borrow_mut().need_render = false;
        }
        let frame = if crate::render::wgpu_ctx::current().is_some() {
            layer_core::render_viewport_frame_async(&mut self.vm).await
        } else {
            layer_core::render_viewport_frame(&mut self.vm)
        };
        self.frame_count = self.frame_count.saturating_add(1);
        self.last_frame = Some(frame.clone());
        frame
    }

    /// Render the active window frame to an RGBA canvas (top-down rows).
    /// Cached: renders only when `force` or the host requested a redraw since
    /// the last call.
    pub fn render_rgba(&mut self, force: bool) -> (u32, u32, Vec<u8>) {
        if !force {
            if let Some(frame) = &self.last_frame {
                return frame.clone();
            }
        }
        let Some(host) = host_handle(&self.vm) else {
            return (1, 1, vec![0, 0, 0, 0]);
        };
        host.borrow_mut().need_render = false;
        // Present the active window into the fixed host viewport (NimbusVN
        // compositor model): modal windows are letterboxed into the same
        // host canvas so frame size and input mapping never diverge.
        let frame = layer_core::render_viewport_frame(&mut self.vm);
        self.frame_count = self.frame_count.saturating_add(1);
        if force {
            // Forced renders hand the frame buffer straight to the host; a
            // cached copy would clone the full RGBA buffer every frame.
            self.last_frame = None;
        } else {
            self.last_frame = Some(frame.clone());
        }
        frame
    }

    /// Whether a pipelined GPU capture is still in flight.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn has_pending_capture(&self) -> bool {
        self.pending_capture.is_some()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn has_pending_capture(&self) -> bool {
        false
    }

    /// Pipelined variant of render_rgba(true): the frame composed on the GPU
    /// during the previous call is collected while the current state is
    /// composed asynchronously for the next call (one frame of latency). The
    /// GPU readback wait is therefore removed from the critical path.
    /// dirty = true when the game state changed since the previous call and a
    /// new capture should be started.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_rgba_pipelined(&mut self, dirty: bool) -> (u32, u32, Vec<u8>) {
        let Some(host) = host_handle(&self.vm) else {
            return (1, 1, vec![0, 0, 0, 0]);
        };
        host.borrow_mut().need_render = false;
        if self.pending_capture.is_some() {
            if dirty {
                self.pipeline_idle = 0;
            } else {
                self.pipeline_idle = self.pipeline_idle.saturating_add(1);
            }
            // Start composing the current state BEFORE collecting the previous
            // readback: the GPU composes frame N while the CPU reads frame N-1
            // (the earlier texture->buffer copy is already ahead in the queue,
            // so reusing the frame texture is safe).
            let next = if dirty || self.pipeline_idle < 2 {
                layer_core::start_pipelined_capture(&mut self.vm)
            } else {
                None
            };
            let prev = self.pending_capture.take().unwrap();
            let frame = layer_core::finish_pipelined_capture(&mut self.vm, prev);
            self.pending_capture = next;
            if let Some(frame) = frame {
                self.frame_count = self.frame_count.saturating_add(1);
                self.last_frame = None;
                return frame;
            }
            self.pending_capture = None;
        }
        // No capture in flight (first frame or GPU fallback): render
        // synchronously and seed the next capture for the next call.
        self.pipeline_idle = 0;
        let frame = layer_core::render_viewport_frame(&mut self.vm);
        self.pending_capture = layer_core::start_pipelined_capture(&mut self.vm);
        self.frame_count = self.frame_count.saturating_add(1);
        self.last_frame = None;
        frame
    }
}
