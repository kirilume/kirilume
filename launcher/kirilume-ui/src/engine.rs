//! Engine worker thread + bridge between the egui UI and a krkr-core game.
//!
//! The UI owns the process' single winit event loop (eframe); the game runs
//! on a worker thread driven through [`krkr_core::main::EmbeddedGame`]. The
//! worker sends RGBA frames and host-UI requests (message box / input box /
//! in-game menu) to the UI, and blocks inside a host-UI request until the UI
//! thread answers — so modals never stall the launcher's own event loop.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use krkr_core::main::embed::{self, EmbeddedGame};
use krkr_core::main::host_ui::{HostMenuItem, HostUi, HostUiCtx};
use krkr_core::tjs2::Vm;

/// Keyboard/mouse/touch/control commands from the UI thread to the worker.
#[derive(Debug, PartialEq)]
pub enum EngineCommand {
    PointerMove(i64, i64),
    /// `(button, down, click)`: `click = false` on release suppresses the
    /// synthetic click after a drag gesture.
    PointerButton(i64, bool, bool),
    Wheel(i64),
    KeyDown(i64, bool),
    KeyUp(i64),
    KeyPress(i64),
    Modifiers {
        shift: bool,
        ctrl: bool,
        alt: bool,
    },
    Focus(bool),
    ShowMenu,
    Stop,
    /// Internal: the UI took the last frame, wake the worker so it can render
    /// the next one without waiting for the poll timeout.
    Wake,
}

/// One entry of a menu passed to the UI.
#[derive(Clone, Debug)]
pub struct UiMenuItem {
    pub id: i64,
    pub caption: String,
    pub checked: bool,
    pub enabled: bool,
    pub separator: bool,
    pub children: Vec<UiMenuItem>,
}

/// Host-provided interactive UI request from the engine.
#[derive(Clone, Debug)]
pub enum HostUiRequest {
    Message {
        caption: String,
        text: String,
        buttons: Vec<String>,
    },
    Input {
        caption: String,
        prompt: String,
        initial: String,
    },
    Menu {
        items: Vec<UiMenuItem>,
    },
}

/// Answer sent back to the blocked engine call.
pub enum HostUiAnswer {
    Index(i64),
    Input(Option<String>),
    Item(Option<i64>),
}

struct PendingUi {
    id: u64,
    request: HostUiRequest,
    tx: Option<Sender<HostUiAnswer>>,
}

/// Shared state between the worker thread and the UI.
pub struct Bridge {
    ctx: egui::Context,
    pending: Mutex<Option<PendingUi>>,
    frame: Mutex<Option<(u32, u32, Vec<u8>)>>,
    next_id: AtomicU64,
    cmd_tx: Sender<EngineCommand>,
}

impl Bridge {
    fn new(ctx: egui::Context, cmd_tx: Sender<EngineCommand>) -> Self {
        Self {
            ctx,
            pending: Mutex::new(None),
            frame: Mutex::new(None),
            next_id: AtomicU64::new(1),
            cmd_tx,
        }
    }

    /// Latest rendered game frame (taken once by the UI).
    pub fn take_frame(&self) -> Option<(u32, u32, Vec<u8>)> {
        let taken = self.frame.lock().unwrap_or_else(|e| e.into_inner()).take();
        if taken.is_some() {
            // Wake the worker immediately so the next frame is rendered
            // right away instead of after the poll timeout.
            let _ = self.cmd_tx.send(EngineCommand::Wake);
        }
        taken
    }

    /// Whether a rendered frame is still waiting for the UI to take it.
    pub fn has_pending_frame(&self) -> bool {
        self.frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Pending host-UI request (if the engine is waiting for an answer).
    pub fn pending_request(&self) -> Option<(u64, HostUiRequest)> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|p| (p.id, p.request.clone()))
    }

    /// Answer the pending host-UI request; wakes the engine worker.
    pub fn answer(&self, answer: HostUiAnswer) {
        let taken = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut p) = taken {
            if let Some(tx) = p.tx.take() {
                let _ = tx.send(answer);
            }
        }
    }
}

struct EngineHostUi;

static CURRENT_BRIDGE: Mutex<Option<Arc<Bridge>>> = Mutex::new(None);

fn current_bridge() -> Option<Arc<Bridge>> {
    CURRENT_BRIDGE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

impl EngineHostUi {
    fn ask(&self, build: impl FnOnce() -> HostUiRequest) -> Option<HostUiAnswer> {
        let bridge = current_bridge()?;
        let id = bridge.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = bridge.pending.lock().unwrap_or_else(|e| e.into_inner());
            *pending = Some(PendingUi {
                id,
                request: build(),
                tx: Some(tx),
            });
        }
        // Make the worker's egui context (shared with the UI) schedule a frame.
        bridge.ctx.request_repaint();
        rx.recv().ok()
    }
}

fn items_to_ui(items: &[HostMenuItem]) -> Vec<UiMenuItem> {
    items
        .iter()
        .map(|it| UiMenuItem {
            id: it.id,
            caption: it.caption.clone(),
            checked: it.checked,
            enabled: it.enabled,
            separator: it.separator,
            children: items_to_ui(&it.children),
        })
        .collect()
}

impl HostUi for EngineHostUi {
    fn message_box(&self, _ctx: &HostUiCtx, caption: &str, text: &str, buttons: &[String]) -> i64 {
        let labels: Vec<String> = if buttons.is_empty() {
            vec!["OK".to_string()]
        } else {
            buttons.to_vec()
        };
        let cap = caption.to_string();
        let txt = text.to_string();
        match self.ask(move || HostUiRequest::Message {
            caption: cap,
            text: txt,
            buttons: labels.clone(),
        }) {
            Some(HostUiAnswer::Index(i)) if i >= 0 => i,
            _ => 0,
        }
    }

    fn input_box(
        &self,
        _ctx: &HostUiCtx,
        caption: &str,
        prompt: &str,
        initial: &str,
    ) -> Option<String> {
        let cap = caption.to_string();
        let pr = prompt.to_string();
        let init = initial.to_string();
        match self.ask(move || HostUiRequest::Input {
            caption: cap,
            prompt: pr,
            initial: init,
        }) {
            Some(HostUiAnswer::Input(v)) => v,
            _ => None,
        }
    }

    fn popup_menu(
        &self,
        _ctx: &HostUiCtx,
        _x: i64,
        _y: i64,
        items: &[HostMenuItem],
    ) -> Option<i64> {
        let ui_items = items_to_ui(items);
        match self.ask(move || HostUiRequest::Menu { items: ui_items }) {
            Some(HostUiAnswer::Item(id)) => id,
            _ => None,
        }
    }
}

static PLUGINS_ONCE: OnceLock<()> = OnceLock::new();

/// A running game session on the worker thread.
pub struct EngineSession {
    pub cmd_tx: Sender<EngineCommand>,
    pub bridge: Arc<Bridge>,
    pub exit_rx: Receiver<Result<(), String>>,
}

impl EngineSession {
    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

/// Spawn the engine worker for `path`. `ctx` is the egui context used to
/// request repaints when frames / host-UI requests arrive.
pub fn spawn(ctx: egui::Context, path: String) -> Result<EngineSession, String> {
    PLUGINS_ONCE.get_or_init(|| krkr_plugin::register_plugins());
    krkr_core::main::host_ui::set_host_ui(Box::new(EngineHostUi));
    let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>();
    let bridge = Arc::new(Bridge::new(ctx.clone(), cmd_tx.clone()));
    *CURRENT_BRIDGE.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge.clone());
    let (exit_tx, exit_rx) = mpsc::channel::<Result<(), String>>();
    let bridge_for_worker = bridge.clone();
    let ctx_for_worker = ctx;
    thread::Builder::new()
        .name("kirilume-engine".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let result = run_engine(&path, cmd_rx, &bridge_for_worker, &ctx_for_worker);
            *CURRENT_BRIDGE.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = exit_tx.send(result);
            ctx_for_worker.request_repaint();
        })
        .map_err(|e| format!("无法启动引擎线程: {}", e))?;
    Ok(EngineSession {
        cmd_tx,
        bridge,
        exit_rx,
    })
}

fn apply_command(game: &mut EmbeddedGame, cmd: EngineCommand) {
    match cmd {
        EngineCommand::PointerMove(x, y) => game.pointer_move(x, y),
        EngineCommand::PointerButton(b, down, click) => game.pointer_button_ex(b, down, click),
        EngineCommand::Wheel(d) => game.wheel(d),
        EngineCommand::KeyDown(k, rep) => game.key_down(k, rep),
        EngineCommand::KeyUp(k) => game.key_up(k),
        EngineCommand::KeyPress(c) => game.key_press(c),
        EngineCommand::Modifiers { shift, ctrl, alt } => game.set_modifiers(shift, ctrl, alt),
        EngineCommand::Focus(active) => game.set_active(active),
        EngineCommand::ShowMenu => game.show_window_menu(),
        EngineCommand::Stop => game.request_stop(),
        EngineCommand::Wake => {}
    }
}

/// Apply a command directly to the VM (used by the modal-loop input pump:
/// `Window.showModal()` blocks the session driver inside script code, so the
/// queued commands must be dispatched on the nested loop's iteration).
fn apply_command_vm(vm: &mut Vm, cmd: EngineCommand) {
    match cmd {
        EngineCommand::PointerMove(x, y) => embed::pointer_move(vm, x, y),
        EngineCommand::PointerButton(b, down, click) => {
            embed::pointer_button_ex(vm, b, down, click)
        }
        EngineCommand::Wheel(d) => embed::wheel(vm, d),
        EngineCommand::KeyDown(k, rep) => embed::key_down(vm, k, rep),
        EngineCommand::KeyUp(k) => embed::key_up(vm, k),
        EngineCommand::KeyPress(c) => embed::key_press(vm, c),
        EngineCommand::Modifiers { shift, ctrl, alt } => embed::set_modifiers(vm, shift, ctrl, alt),
        EngineCommand::Focus(active) => embed::set_active(vm, active),
        EngineCommand::ShowMenu => embed::show_window_menu(vm),
        EngineCommand::Stop => embed::request_stop(vm),
        EngineCommand::Wake => {}
    }
}

fn publish_frame(bridge: &Arc<Bridge>, ctx: &egui::Context, w: u32, h: u32, pixels: Vec<u8>) {
    *bridge.frame.lock().unwrap_or_else(|e| e.into_inner()) = Some((w, h, pixels));
    ctx.request_repaint();
}

fn run_engine(
    path: &str,
    cmd_rx: Receiver<EngineCommand>,
    bridge: &Arc<Bridge>,
    ctx: &egui::Context,
) -> Result<(), String> {
    // The main loop and the nested modal-loop pump run on this same worker
    // thread, so the receiver is shared through an `Rc<RefCell<_>>`.
    // Initialise the shared GPU compositor up front: otherwise core layers
    // fall back to the CPU compositor until a plugin (E-mote / D3D draw
    // device) initialises wgpu, which costs ~20ms+ per frame on mobile.
    let _ = krkr_core::render::wgpu_ctx::ensure();
    let cmd_rx = Rc::new(RefCell::new(cmd_rx));
    let pump_rx = cmd_rx.clone();
    let present_bridge = bridge.clone();
    let present_ctx = ctx.clone();
    let mut game = EmbeddedGame::boot_with(Path::new(path), move |vm| {
        // Frames rendered inside a nested `Window.showModal()` loop.
        let b = present_bridge.clone();
        let c = present_ctx.clone();
        embed::set_presenter(vm, move |w, h, pixels| {
            publish_frame(&b, &c, w, h, pixels.to_vec());
        });
        // Input / stop commands queued while the driver is blocked in a modal.
        let rx = pump_rx.clone();
        embed::set_modal_pump(vm, move |vm| loop {
            let cmd = { rx.borrow_mut().try_recv() };
            match cmd {
                Ok(cmd) => apply_command_vm(vm, cmd),
                Err(_) => break,
            }
        });
    })?;
    let mut rendered_first = false;
    loop {
        loop {
            let cmd = { cmd_rx.borrow_mut().try_recv() };
            match cmd {
                Ok(cmd) => apply_command(&mut game, cmd),
                Err(_) => break,
            }
        }
        if game.exit_requested() {
            break;
        }
        let need_render = game.tick();
        if game.exit_requested() {
            break;
        }
        // Back-pressure: render only when the UI has consumed the previous
        // frame. This keeps the engine from overwriting unseen frames (and
        // stops rendering entirely while the app is in the background).
        // A pipelined capture still in flight must be drained even when the
        // state stopped changing, so the latest frame reaches the UI.
        let dirty = need_render || !rendered_first;
        if (dirty || game.has_pending_capture()) && !bridge.has_pending_frame() {
            #[cfg(not(target_arch = "wasm32"))]
            let (w, h, pixels) = game.render_rgba_pipelined(dirty);
            #[cfg(target_arch = "wasm32")]
            let (w, h, pixels) = game.render_rgba(dirty);
            publish_frame(bridge, ctx, w, h, pixels);
            rendered_first = true;
        }
        // Wake early when input arrives; otherwise pace the loop (~120 Hz max).
        let recv = { cmd_rx.borrow_mut().recv_timeout(Duration::from_millis(8)) };
        match recv {
            Ok(cmd) => apply_command(&mut game, cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => game.request_stop(),
        }
    }
    Ok(())
}

/// Map an egui key to the engine's virtual-key code (Windows VK numbering,
/// matching the winit host's `map_key`).
pub fn map_key(key: egui::Key) -> Option<i64> {
    use egui::Key as K;
    Some(match key {
        K::ArrowDown => 40,
        K::ArrowLeft => 37,
        K::ArrowRight => 39,
        K::ArrowUp => 38,
        K::Escape => 27,
        K::Tab => 9,
        K::Backspace => 8,
        K::Enter => 13,
        K::Space => 32,
        K::Delete => 46,
        K::Insert => 45,
        K::Home => 36,
        K::End => 35,
        K::PageUp => 33,
        K::PageDown => 34,
        K::Minus => 189,
        K::Plus | K::Equals => 187,
        K::Comma => 188,
        K::Period => 190,
        K::Slash => 191,
        K::Semicolon => 186,
        K::OpenBracket => 219,
        K::Backslash => 220,
        K::CloseBracket => 221,
        K::F1 => 112,
        K::F2 => 113,
        K::F3 => 114,
        K::F4 => 115,
        K::F5 => 116,
        K::F6 => 117,
        K::F7 => 118,
        K::F8 => 119,
        K::F9 => 120,
        K::F10 => 121,
        K::F11 => 122,
        K::F12 => 123,
        // Letters
        K::A => 65, K::B => 66, K::C => 67, K::D => 68, K::E => 69, K::F => 70,
        K::G => 71, K::H => 72, K::I => 73, K::J => 74, K::K => 75, K::L => 76,
        K::M => 77, K::N => 78, K::O => 79, K::P => 80, K::Q => 81, K::R => 82,
        K::S => 83, K::T => 84, K::U => 85, K::V => 86, K::W => 87, K::X => 88,
        K::Y => 89, K::Z => 90,
        // Digits
        K::Num0 => 48, K::Num1 => 49, K::Num2 => 50, K::Num3 => 51, K::Num4 => 52,
        K::Num5 => 53, K::Num6 => 54, K::Num7 => 55, K::Num8 => 56, K::Num9 => 57,
        _ => return None,
    })
}
