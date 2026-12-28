//! Queued input events (mirrors `TVPPostInputEvent` + the input event queue in
//! `TVPEvent.cpp`) and the modal-window OS input poller.

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::classes::layer_core;
use crate::classes::layer_input as li;
use crate::classes::window::WindowState;
use crate::main::host::{host_handle, HostHandle};

const SS_SHIFT: i64 = 0x01;
const SS_ALT: i64 = 0x02;
const SS_CTRL: i64 = 0x04;
const SS_LEFT: i64 = 0x08;
const SS_RIGHT: i64 = 0x10;
const SS_MIDDLE: i64 = 0x20;

const VK_LBUTTON: i64 = 0x01;
const VK_RBUTTON: i64 = 0x02;
const VK_MBUTTON: i64 = 0x04;

#[derive(Clone, Debug)]
pub enum QueuedInput {
    MouseMove {
        target: ObjId,
        x: i64,
        y: i64,
        shift: i64,
    },
    MouseDown {
        target: ObjId,
        x: i64,
        y: i64,
        button: i64,
        shift: i64,
    },
    MouseUp {
        target: ObjId,
        x: i64,
        y: i64,
        button: i64,
        shift: i64,
    },
    Click {
        target: ObjId,
        x: i64,
        y: i64,
    },
    DoubleClick {
        target: ObjId,
        x: i64,
        y: i64,
    },
    KeyDown {
        target: ObjId,
        key: i64,
        shift: i64,
    },
    KeyUp {
        target: ObjId,
        key: i64,
        shift: i64,
    },
    KeyPress {
        target: ObjId,
        code: i64,
    },
}

impl QueuedInput {
    pub fn target(&self) -> ObjId {
        use QueuedInput::*;
        match self {
            MouseMove { target, .. }
            | MouseDown { target, .. }
            | MouseUp { target, .. }
            | Click { target, .. }
            | DoubleClick { target, .. }
            | KeyDown { target, .. }
            | KeyUp { target, .. }
            | KeyPress { target, .. } => *target,
        }
    }
}

#[derive(Default, Clone)]
pub struct OsModalState {
    /// Leading UTF-16 code unit of a surrogate pair split across `WM_CHAR`.
    pub pending_high_surrogate: Option<u16>,
}

pub fn shift_flags(vm: &Vm) -> i64 {
    let Some(h) = host_handle(vm) else {
        return 0;
    };
    let hb = h.borrow();
    let mut s = 0i64;
    if hb.key_state.get(&0x10).copied().unwrap_or(false) {
        s |= SS_SHIFT;
    }
    if hb.key_state.get(&0x12).copied().unwrap_or(false) {
        s |= SS_ALT;
    }
    if hb.key_state.get(&0x11).copied().unwrap_or(false) {
        s |= SS_CTRL;
    }
    if hb.key_state.get(&VK_LBUTTON).copied().unwrap_or(false) {
        s |= SS_LEFT;
    }
    if hb.key_state.get(&VK_RBUTTON).copied().unwrap_or(false) {
        s |= SS_RIGHT;
    }
    if hb.key_state.get(&VK_MBUTTON).copied().unwrap_or(false) {
        s |= SS_MIDDLE;
    }
    s
}

fn target_local(vm: &Vm, hx: i64, hy: i64) -> Option<(ObjId, i64, i64)> {
    layer_core::active_window_point(vm, hx, hy)
}

fn set_mouse_pos(vm: &mut Vm, hx: i64, hy: i64) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.mouse_x = hx;
        hb.mouse_y = hy;
    }
}

fn enqueue(vm: &mut Vm, ev: QueuedInput) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().input_queue.push_back(ev);
    }
}

pub fn post_mouse_move(vm: &mut Vm, hx: i64, hy: i64) {
    set_mouse_pos(vm, hx, hy);
    let shift = shift_flags(vm);
    if let Some((target, x, y)) = target_local(vm, hx, hy) {
        enqueue(
            vm,
            QueuedInput::MouseMove {
                target,
                x,
                y,
                shift,
            },
        );
    }
}

pub fn post_mouse_button(vm: &mut Vm, down: bool, button: i64, hx: i64, hy: i64) {
    set_mouse_pos(vm, hx, hy);
    if down {
        let vk = match button {
            0 => VK_LBUTTON,
            1 => VK_RBUTTON,
            2 => VK_MBUTTON,
            _ => 0,
        };
        if vk != 0 {
            if let Some(h) = host_handle(vm) {
                let mut hb = h.borrow_mut();
                hb.key_state.insert(vk, true);
                hb.key_async_pressed.insert(vk);
            }
        }
        let shift = shift_flags(vm);
        if let Some((target, x, y)) = target_local(vm, hx, hy) {
            enqueue(
                vm,
                QueuedInput::MouseDown {
                    target,
                    x,
                    y,
                    button,
                    shift,
                },
            );
        }
    } else {
        let vk = match button {
            0 => VK_LBUTTON,
            1 => VK_RBUTTON,
            2 => VK_MBUTTON,
            _ => 0,
        };
        if vk != 0 {
            if let Some(h) = host_handle(vm) {
                h.borrow_mut().key_state.remove(&vk);
            }
        }
        let shift = shift_flags(vm);
        if let Some((target, x, y)) = target_local(vm, hx, hy) {
            if button == 0 {
                enqueue(vm, QueuedInput::Click { target, x, y });
            }
            enqueue(
                vm,
                QueuedInput::MouseUp {
                    target,
                    x,
                    y,
                    button,
                    shift,
                },
            );
        }
    }
}

pub fn post_wheel(vm: &mut Vm, shift: i64, delta: i64, hx: i64, hy: i64) {
    set_mouse_pos(vm, hx, hy);
    if let Some((target, x, y)) = target_local(vm, hx, hy) {
        let _ = dispatch_window_event(
            vm,
            target,
            "onMouseWheel",
            vec![
                Value::Integer(shift),
                Value::Integer(delta),
                Value::Integer(x),
                Value::Integer(y),
            ],
        );
        let _ = li::fire_mouse_wheel(vm, target, shift, delta, x, y);
    }
}

pub fn post_key_down(vm: &mut Vm, key: i64) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.key_state.insert(key, true);
        hb.key_async_pressed.insert(key);
    }
    let shift = shift_flags(vm);
    if let Some(target) = layer_core::active_window_id(vm) {
        enqueue(
            vm,
            QueuedInput::KeyDown {
                target,
                key,
                shift,
            },
        );
    }
}

pub fn post_key_up(vm: &mut Vm, key: i64) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().key_state.remove(&key);
    }
    let shift = shift_flags(vm);
    if let Some(target) = layer_core::active_window_id(vm) {
        enqueue(vm, QueuedInput::KeyUp { target, key, shift });
    }
}

pub fn post_key_press(vm: &mut Vm, code: i64) {
    let Some(target) = layer_core::active_window_id(vm) else {
        return;
    };
    let use_mouse_key = vm
        .native_state::<WindowState>(target)
        .map(|ws| ws.use_mouse_key)
        .unwrap_or(false);
    if use_mouse_key && (code == 0x1b || code == 13 || code == 32) {
        return;
    }
    enqueue(vm, QueuedInput::KeyPress { target, code });
}

pub fn post_text_input(vm: &mut Vm, text: &str) {
    for ch in text.chars() {
        post_key_press(vm, ch as i64);
    }
}

fn window_event_target_ok(vm: &Vm, target: ObjId) -> bool {
    let Some(o) = vm.arena.get(target) else {
        return false;
    };
    if o.invalidated {
        return false;
    }
    vm.native_state::<WindowState>(target)
        .map(|ws| ws.visible)
        .unwrap_or(false)
}

pub fn dispatch_window_event(
    vm: &mut Vm,
    target: ObjId,
    name: &str,
    args: Vec<Value>,
) -> Result<(), TjsThrow> {
    if !window_event_target_ok(vm, target) {
        return Ok(());
    }
    let _ = vm.invoke_member(target, name, args)?;
    Ok(())
}

fn dispatch_queued(vm: &mut Vm, ev: QueuedInput) -> Result<(), TjsThrow> {
    match ev {
        QueuedInput::MouseMove {
            target,
            x,
            y,
            shift,
        } => {
            dispatch_window_event(
                vm,
                target,
                "onMouseMove",
                vec![Value::Integer(x), Value::Integer(y), Value::Integer(shift)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_mouse_move(vm, target, x, y, shift)?;
            }
        }
        QueuedInput::MouseDown {
            target,
            x,
            y,
            button,
            shift,
        } => {
            dispatch_window_event(
                vm,
                target,
                "onMouseDown",
                vec![
                    Value::Integer(x),
                    Value::Integer(y),
                    Value::Integer(button),
                    Value::Integer(shift),
                ],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_mouse_down(vm, target, x, y, button, shift)?;
            }
        }
        QueuedInput::MouseUp {
            target,
            x,
            y,
            button,
            shift,
        } => {
            dispatch_window_event(
                vm,
                target,
                "onMouseUp",
                vec![
                    Value::Integer(x),
                    Value::Integer(y),
                    Value::Integer(button),
                    Value::Integer(shift),
                ],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_mouse_up(vm, target, x, y, button, shift)?;
            }
        }
        QueuedInput::Click { target, x, y } => {
            dispatch_window_event(
                vm,
                target,
                "onClick",
                vec![Value::Integer(x), Value::Integer(y)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_click(vm, target, x, y)?;
            }
        }
        QueuedInput::DoubleClick { target, x, y } => {
            dispatch_window_event(
                vm,
                target,
                "onDoubleClick",
                vec![Value::Integer(x), Value::Integer(y)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_double_click(vm, target, x, y)?;
            }
        }
        QueuedInput::KeyDown { target, key, shift } => {
            dispatch_window_event(
                vm,
                target,
                "onKeyDown",
                vec![Value::Integer(key), Value::Integer(shift)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_key_down(vm, target, key, shift)?;
            }
        }
        QueuedInput::KeyUp { target, key, shift } => {
            dispatch_window_event(
                vm,
                target,
                "onKeyUp",
                vec![Value::Integer(key), Value::Integer(shift)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_key_up(vm, target, key, shift)?;
            }
        }
        QueuedInput::KeyPress { target, code } => {
            let ch = char::from_u32(code as u32)
                .map(|c| c.to_string())
                .unwrap_or_default();
            dispatch_window_event(
                vm,
                target,
                "onKeyPress",
                vec![Value::string(ch)],
            )?;
            if window_event_target_ok(vm, target) {
                li::fire_key_press(vm, target, code)?;
            }
        }
    }
    Ok(())
}

/// Deliver all queued input events. A handler may enter a modal loop, in
/// which case that loop's event tick processes any remaining events.
pub fn process_queued_input(vm: &mut Vm, host: &HostHandle) -> Result<(), TjsThrow> {
    loop {
        let ev = host.borrow_mut().input_queue.pop_front();
        let Some(ev) = ev else {
            break;
        };
        // While a modal window is active, stale queued input addressed to the
        // underlying window must not leak through to it.
        if let Some(active) = layer_core::active_window_id(vm) {
            if active != ev.target() {
                let in_modal = vm
                    .native_state::<WindowState>(active)
                    .map(|ws| ws.modal || ws.in_modal)
                    .unwrap_or(false);
                if in_modal {
                    continue;
                }
            }
        }
        dispatch_queued(vm, ev)?;
        if host.borrow().exit_requested {
            break;
        }
    }
    Ok(())
}

/// Pump OS mouse/keyboard messages while a modal window is running.
///
/// The winit event loop is blocked by the nested modal loop, so input messages
/// would pile up in the thread's Win32 message queue and be replayed to the
/// window underneath once the modal returns (click-through). Draining them here
/// mirrors the reference `host_pump()` in `TVPDrawSceneOnce`, routing every
/// event to the active (modal) window.
///
/// Embedding hosts (the launcher) install a `modal_pump` on the host instead:
/// it is called on every platform first so queued host input (pointer / keys /
/// touch / stop) reaches the active modal window.
pub fn poll_os_modal_input(vm: &mut Vm) {
    let pump = host_handle(vm).and_then(|h| h.borrow_mut().modal_pump.take());
    if let Some(mut pump) = pump {
        pump(vm);
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().modal_pump = Some(pump);
        }
    }
    #[cfg(windows)]
    {
        let hwnd = match host_handle(vm) {
            Some(h) => h.borrow().hwnd,
            None => None,
        };
        let Some(hwnd) = hwnd else {
            return;
        };
        if let Some((cw, ch)) = win32::client_size(hwnd) {
            if let Some(h) = host_handle(vm) {
                h.borrow_mut().window_px = Some((cw, ch));
            }
        }
        let events = win32::drain_input(hwnd);
        for ev in events {
            match ev {
                win32::InputMsg::Move { x, y } => post_mouse_move(vm, x as i64, y as i64),
                win32::InputMsg::Button { down, button, x, y } => {
                    post_mouse_button(vm, down, button, x as i64, y as i64);
                }
                win32::InputMsg::Wheel { delta, x, y } => {
                    // Reference KRKR_Trig_MouseScroll: wheel up posts -120.
                    if delta != 0 {
                        let d = if delta > 0 { -120 } else { 120 };
                        let shift = shift_flags(vm);
                        post_wheel(vm, shift, d, x as i64, y as i64);
                    }
                }
                win32::InputMsg::Key { down, vk } => {
                    if down {
                        post_key_down(vm, vk);
                    } else {
                        post_key_up(vm, vk);
                    }
                }
                win32::InputMsg::Char(unit) => {
                    let mut code = None;
                    if let Some(h) = host_handle(vm) {
                        let mut hb = h.borrow_mut();
                        let st = hb
                            .modal_os_state
                            .get_or_insert_with(OsModalState::default);
                        if (0xD800..=0xDBFF).contains(&unit) {
                            st.pending_high_surrogate = Some(unit);
                        } else if (0xDC00..=0xDFFF).contains(&unit) {
                            if let Some(hi) = st.pending_high_surrogate.take() {
                                let cp = 0x10000
                                    + ((((hi as u32) - 0xD800) << 10) | ((unit as u32) - 0xDC00));
                                code = Some(cp as i64);
                            } else {
                                code = Some(unit as i64);
                            }
                        } else {
                            st.pending_high_surrogate = None;
                            code = Some(unit as i64);
                        }
                    }
                    if let Some(code) = code {
                        post_key_press(vm, code);
                    }
                }
            }
        }
    }
}

pub fn begin_modal_os_input(vm: &mut Vm) {
    #[cfg(windows)]
    {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().modal_os_state = Some(OsModalState::default());
        }
    }
    #[cfg(not(windows))]
    {
        let _ = vm;
    }
}

pub fn end_modal_os_input(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().modal_os_state = None;
    }
}

/// Map an SDL scancode-style key name to a Windows virtual-key code
/// (`KAG`/TJS `onKeyDown` key codes follow VK codes).
pub fn key_name_to_vk(name: &str) -> Option<i64> {
    let n = name.trim().to_ascii_uppercase();
    let vk = match n.as_str() {
        "ESCAPE" | "ESC" => 0x1B,
        "RETURN" | "ENTER" => 0x0D,
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "BACKSPACE" => 0x08,
        "DELETE" => 0x2E,
        "INSERT" => 0x2D,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "SHIFT" | "LSHIFT" | "RSHIFT" => 0x10,
        "CTRL" | "CONTROL" | "LCTRL" | "RCTRL" => 0x11,
        "ALT" | "LALT" | "RALT" => 0x12,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        s if s.len() == 1 => {
            let c = s.chars().next()?;
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase() as i64
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vk)
}

#[cfg(windows)]
mod win32 {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        lprivate: u32,
    }
    #[link(name = "user32")]
    // main::app declares the same user32 entry points with its own Msg type;
    // both signatures are layout-identical, so the clash is intentional.
    #[allow(clashing_extern_declarations)]
    extern "system" {
        fn ScreenToClient(hwnd: isize, lp_point: *mut Point) -> i32;
        fn GetClientRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
        fn PeekMessageW(
            lp_msg: *mut Msg,
            hwnd: isize,
            w_min: u32,
            w_max: u32,
            w_remove: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
    }

    const PM_REMOVE: u32 = 0x0001;
    const WM_KEYFIRST: u32 = 0x0100;
    const WM_KEYLAST: u32 = 0x0109;
    const WM_MOUSEFIRST: u32 = 0x0200;
    const WM_MOUSELAST: u32 = 0x020E;

    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const WM_CHAR: u32 = 0x0102;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const WM_SYSKEYUP: u32 = 0x0105;
    const WM_SYSCHAR: u32 = 0x0106;

    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONDOWN: u32 = 0x0204;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_RBUTTONDBLCLK: u32 = 0x0206;
    const WM_MBUTTONDOWN: u32 = 0x0207;
    const WM_MBUTTONUP: u32 = 0x0208;
    const WM_MBUTTONDBLCLK: u32 = 0x0209;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_XBUTTONDOWN: u32 = 0x020B;
    const WM_XBUTTONUP: u32 = 0x020C;
    const WM_XBUTTONDBLCLK: u32 = 0x020D;

    pub enum InputMsg {
        Move {
            x: i32,
            y: i32,
        },
        Button {
            down: bool,
            button: i64,
            x: i32,
            y: i32,
        },
        Wheel {
            delta: i32,
            x: i32,
            y: i32,
        },
        Key {
            down: bool,
            vk: i64,
        },
        Char(u16),
    }

    fn normalize_vk(vk: usize) -> Option<i64> {
        let vk = vk as i64;
        if vk <= 0 || vk > 0xFF {
            return None;
        }
        Some(match vk {
            0xA0 | 0xA1 => 0x10,
            0xA2 | 0xA3 => 0x11,
            0xA4 | 0xA5 => 0x12,
            other => other,
        })
    }

    fn lo_word(l: isize) -> i32 {
        (l & 0xFFFF) as u16 as i16 as i32
    }
    fn hi_word(l: isize) -> i32 {
        ((l >> 16) & 0xFFFF) as u16 as i16 as i32
    }

    pub fn client_size(hwnd: isize) -> Option<(u32, u32)> {
        unsafe {
            let mut r = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetClientRect(hwnd, &mut r) == 0 {
                return None;
            }
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if w <= 0 || h <= 0 {
                None
            } else {
                Some((w as u32, h as u32))
            }
        }
    }

    /// Remove queued keyboard/mouse messages for `hwnd` and translate them to
    /// engine input events. `PM_REMOVE` drops the messages before winit can
    /// dispatch them later, avoiding replay to the window under a modal.
    pub fn drain_input(hwnd: isize) -> Vec<InputMsg> {
        let mut out = Vec::new();
        let mut msg = Msg {
            hwnd: 0,
            message: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            pt: Point { x: 0, y: 0 },
            lprivate: 0,
        };
        unsafe {
            while PeekMessageW(&mut msg, hwnd, WM_KEYFIRST, WM_KEYLAST, PM_REMOVE) != 0 {
                match msg.message {
                    WM_KEYDOWN | WM_SYSKEYDOWN => {
                        if let Some(vk) = normalize_vk(msg.wparam) {
                            out.push(InputMsg::Key { down: true, vk });
                        }
                        // The regular winit pump translates key messages into
                        // WM_CHAR before dispatching; do the same so text
                        // input keeps working while the pump is blocked.
                        TranslateMessage(&msg);
                    }
                    WM_KEYUP | WM_SYSKEYUP => {
                        if let Some(vk) = normalize_vk(msg.wparam) {
                            out.push(InputMsg::Key { down: false, vk });
                        }
                    }
                    WM_CHAR | WM_SYSCHAR => out.push(InputMsg::Char(msg.wparam as u16)),
                    _ => {}
                }
            }
            while PeekMessageW(&mut msg, hwnd, WM_MOUSEFIRST, WM_MOUSELAST, PM_REMOVE) != 0 {
                let w = msg.wparam;
                let l = msg.lparam;
                let x = lo_word(l);
                let y = hi_word(l);
                match msg.message {
                    WM_MOUSEMOVE => out.push(InputMsg::Move { x, y }),
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => out.push(InputMsg::Button {
                        down: true,
                        button: 0,
                        x,
                        y,
                    }),
                    WM_LBUTTONUP => out.push(InputMsg::Button {
                        down: false,
                        button: 0,
                        x,
                        y,
                    }),
                    WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => out.push(InputMsg::Button {
                        down: true,
                        button: 1,
                        x,
                        y,
                    }),
                    WM_RBUTTONUP => out.push(InputMsg::Button {
                        down: false,
                        button: 1,
                        x,
                        y,
                    }),
                    WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => out.push(InputMsg::Button {
                        down: true,
                        button: 2,
                        x,
                        y,
                    }),
                    WM_MBUTTONUP => out.push(InputMsg::Button {
                        down: false,
                        button: 2,
                        x,
                        y,
                    }),
                    WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP => {
                        let button = match (w >> 16) & 0xFFFF {
                            1 => 3,
                            2 => 4,
                            _ => continue,
                        };
                        out.push(InputMsg::Button {
                            down: msg.message != WM_XBUTTONUP,
                            button,
                            x,
                            y,
                        });
                    }
                    WM_MOUSEWHEEL => {
                        // WM_MOUSEWHEEL carries screen coordinates in lParam.
                        let delta = ((w >> 16) & 0xFFFF) as u16 as i16 as i32;
                        let mut p = Point { x, y };
                        if ScreenToClient(hwnd, &mut p) != 0 {
                            out.push(InputMsg::Wheel {
                                delta,
                                x: p.x,
                                y: p.y,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }
}
