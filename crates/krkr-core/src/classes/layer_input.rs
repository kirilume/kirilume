//! Per-layer-tree-owner input routing, mirroring `core/render/LayerManager.cpp`.
//!
//! Works on any "layer tree owner" object that carries a `WindowState`
//! component: `Window` instances and `BitmapLayerTreeOwner` instances.

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::classes::layer_core::{
    layer_at, node_enabled, search_first_focusable, set_focus_to, to_layer_coords, LayerState,
};
use crate::classes::layer_methods::{
    default_key_down, default_key_press, default_key_up, get_next_focusable, get_prev_focusable,
};
use crate::classes::window::WindowState;

const SS_SHIFT: i64 = 0x01;
const SS_ALT: i64 = 0x02;
const SS_CTRL: i64 = 0x04;

fn layer_valid(vm: &Vm, layer: ObjId) -> bool {
    vm.arena
        .get(layer)
        .map(|o| !o.invalidated)
        .unwrap_or(false)
        && vm.native_state::<LayerState>(layer).is_ok()
}

fn layer_at_valid(vm: &mut Vm, owner: ObjId, x: i64, y: i64) -> Option<ObjId> {
    let l = layer_at(vm, owner, x, y)?;
    if layer_valid(vm, l) {
        Some(l)
    } else {
        None
    }
}

fn valid_capture(vm: &Vm, owner: ObjId) -> Option<ObjId> {
    let c = vm.native_state::<WindowState>(owner).ok()?.capture_layer?;
    if layer_valid(vm, c) {
        Some(c)
    } else {
        None
    }
}

fn call_layer(vm: &mut Vm, layer: ObjId, method: &str, args: Vec<Value>) -> Result<(), TjsThrow> {
    if !layer_valid(vm, layer) {
        return Ok(());
    }
    let _ = vm.call_method(Value::Object(layer), method, args)?;
    Ok(())
}

fn is_lto(vm: &Vm, owner: ObjId) -> bool {
    vm.native_state::<crate::classes::tree_owner::BitmapLayerTreeOwnerState>(owner)
        .is_ok()
}

/// `LayerManager::SetMouseCursor` → owner notification.
fn set_mouse_cursor(vm: &mut Vm, owner: ObjId, cursor: i64) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(
            Value::Object(owner),
            "onSetMouseCursor",
            vec![Value::Integer(cursor)],
        )?;
    } else if let Ok(mut ws) = vm.native_state_mut::<WindowState>(owner) {
        ws.mouse_cursor_state = cursor;
    }
    Ok(())
}

/// `LayerManager::SetHint` → owner notification.
pub fn mgr_set_hint(
    vm: &mut Vm,
    owner: ObjId,
    sender: Option<ObjId>,
    hint: &str,
) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let sv = sender.map(Value::Object).unwrap_or(Value::Void);
        let _ = vm.call_method(
            Value::Object(owner),
            "onSetHintText",
            vec![sv, Value::string(hint.to_string())],
        )?;
    }
    Ok(())
}

/// `LayerManager::SetCursorPos` → owner notification.
pub fn mgr_set_cursor_pos(vm: &mut Vm, owner: ObjId, x: i64, y: i64) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(
            Value::Object(owner),
            "onSetCursorPos",
            vec![Value::Integer(x), Value::Integer(y)],
        )?;
    } else {
        if let Some(h) = crate::main::host::host_handle(vm) {
            let mut hb = h.borrow_mut();
            hb.mouse_x = x;
            hb.mouse_y = y;
        }
    }
    Ok(())
}

/// `LayerManager::GetCursorPos`.
pub fn mgr_get_cursor_pos(vm: &mut Vm, owner: ObjId) -> Result<(i64, i64), TjsThrow> {
    if is_lto(vm, owner) {
        // OnGetCursorPos only posts events and cannot feed values back
        // (same as the original); report the last known position.
        let (x, y) = {
            let ws = vm.native_state::<WindowState>(owner)?;
            (ws.last_mouse_move_x, ws.last_mouse_move_y)
        };
        let _ = vm.call_method(
            Value::Object(owner),
            "onGetCursorPos",
            vec![Value::Integer(x), Value::Integer(y)],
        )?;
        Ok((x, y))
    } else {
        let ws = vm.native_state::<WindowState>(owner)?;
        Ok((ws.last_mouse_move_x, ws.last_mouse_move_y))
    }
}

/// Layer's active cursor (walks up parents while 0).
fn layer_active_cursor(vm: &Vm, layer: ObjId) -> i64 {
    let mut cur = layer;
    for _ in 0..64 {
        let Ok(st) = vm.native_state::<LayerState>(cur) else {
            break;
        };
        if st.cursor != 0 {
            return st.cursor;
        }
        match st.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    0
}

/// Layer's active hint: `(sender_layer, hint)` or `None` when hint sensing is
/// ignored.
fn layer_active_hint(vm: &Vm, layer: ObjId) -> Option<String> {
    let st = vm.native_state::<LayerState>(layer).ok()?;
    if st.ignore_hint_sensing {
        return None;
    }
    let mut cur = layer;
    for _ in 0..64 {
        let Ok(s) = vm.native_state::<LayerState>(cur) else {
            break;
        };
        let hint = s.hint.clone();
        if !s.show_parent_hint {
            return Some(hint);
        }
        match s.parent {
            Some(p) => cur = p,
            None => return Some(hint),
        }
    }
    None
}

fn set_cursor_of_layer(vm: &mut Vm, owner: ObjId, layer: ObjId) -> Result<(), TjsThrow> {
    let cursor = layer_active_cursor(vm, layer);
    set_mouse_cursor(vm, owner, cursor)
}

fn set_hint_of_layer(vm: &mut Vm, owner: ObjId, layer: ObjId) -> Result<(), TjsThrow> {
    match layer_active_hint(vm, layer) {
        Some(hint) => mgr_set_hint(vm, owner, Some(layer), &hint),
        None => Ok(()),
    }
}

/// A layer property (cursor / hint) changed: update the owner if the layer is
/// the current target (captured layer or layer under the last mouse position).
fn with_cursor_hint_guard(
    vm: &mut Vm,
    f: impl FnOnce(&mut Vm) -> Result<(), TjsThrow>,
) -> Result<(), TjsThrow> {
    let host = crate::main::host::host_handle(vm);
    if let Some(h) = &host {
        if h.borrow().in_notifying_cursor_hint {
            return Ok(());
        }
        h.borrow_mut().in_notifying_cursor_hint = true;
    }
    let r = f(vm);
    if let Some(h) = &host {
        h.borrow_mut().in_notifying_cursor_hint = false;
    }
    r
}

pub fn notify_cursor_change(vm: &mut Vm, layer: ObjId) -> Result<(), TjsThrow> {
    with_cursor_hint_guard(vm, |vm| {
        let Ok(st) = vm.native_state::<LayerState>(layer) else {
            return Ok(());
        };
        let Some(owner) = st.window else {
            return Ok(());
        };
        let Ok(ws) = vm.native_state::<WindowState>(owner) else {
            return Ok(());
        };
        let (mx, my) = (ws.last_mouse_move_x, ws.last_mouse_move_y);
        let capture = ws.capture_layer;
        let target = if let Some(c) = capture {
            Some(c)
        } else {
            layer_at(vm, owner, mx, my)
        };
        if target == Some(layer) {
            set_cursor_of_layer(vm, owner, layer)?;
        }
        Ok(())
    })
}

pub fn notify_hint_change(vm: &mut Vm, layer: ObjId) -> Result<(), TjsThrow> {
    with_cursor_hint_guard(vm, |vm| {
        let Ok(st) = vm.native_state::<LayerState>(layer) else {
            return Ok(());
        };
        let Some(owner) = st.window else {
            return Ok(());
        };
        let Ok(ws) = vm.native_state::<WindowState>(owner) else {
            return Ok(());
        };
        let (mx, my) = (ws.last_mouse_move_x, ws.last_mouse_move_y);
        let capture = ws.capture_layer;
        let target = if let Some(c) = capture {
            Some(c)
        } else {
            layer_at(vm, owner, mx, my)
        };
        if target == Some(layer) {
            set_hint_of_layer(vm, owner, layer)?;
        }
        Ok(())
    })
}

/// `LayerManager::ReleaseCapture`.
pub fn release_capture(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    let (had, capture) = {
        let mut ws = vm.native_state_mut::<WindowState>(owner)?;
        ws.release_capture_called = true;
        (ws.capture_layer.is_some(), ws.capture_layer.take())
    };
    if had {
        if let Some(l) = capture {
            if let Ok(ls) = vm.native_state::<LayerState>(l) {
                if ls.window == Some(owner) {
                    // capture belongs to this owner
                    let _ = l;
                }
            }
        }
        if is_lto(vm, owner) {
            let _ = vm.call_method(Value::Object(owner), "onReleaseMouseCapture", Vec::new())?;
        }
    }
    Ok(())
}

pub fn release_touch_capture(vm: &mut Vm, owner: ObjId, id: u32) -> Result<(), TjsThrow> {
    if let Ok(mut ws) = vm.native_state_mut::<WindowState>(owner) {
        ws.touch_capture.retain(|(tid, _)| *tid != id);
    }
    Ok(())
}

pub fn release_touch_capture_all(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if let Ok(mut ws) = vm.native_state_mut::<WindowState>(owner) {
        ws.touch_capture.clear();
    }
    Ok(())
}

fn touch_capture_layer(vm: &Vm, owner: ObjId, id: u32) -> Option<ObjId> {
    vm.native_state::<WindowState>(owner)
        .ok()
        .and_then(|ws| ws.touch_capture.iter().find(|(tid, _)| *tid == id).map(|(_, l)| *l))
}

fn set_touch_capture(vm: &mut Vm, owner: ObjId, id: u32, layer: ObjId) {
    if let Ok(mut ws) = vm.native_state_mut::<WindowState>(owner) {
        if let Some(e) = ws.touch_capture.iter_mut().find(|(tid, _)| *tid == id) {
            e.1 = layer;
        } else {
            ws.touch_capture.push((id, layer));
        }
    }
}

// ---------------------------------------------------------------------------
// Mouse
// ---------------------------------------------------------------------------

pub fn fire_click(vm: &mut Vm, owner: ObjId, x: i64, y: i64) -> Result<(), TjsThrow> {
    let Some(l) = layer_at_valid(vm, owner, x, y) else {
        return Ok(());
    };
    let capture = valid_capture(vm, owner);
    if capture == Some(l) {
        let (lx, ly) = to_layer_coords(vm, l, x, y);
        call_layer(
            vm,
            l,
            "onClick",
            vec![Value::Integer(lx), Value::Integer(ly)],
        )?;
    }
    Ok(())
}

pub fn fire_double_click(vm: &mut Vm, owner: ObjId, x: i64, y: i64) -> Result<(), TjsThrow> {
    let Some(l) = layer_at_valid(vm, owner, x, y) else {
        return Ok(());
    };
    let (lx, ly) = to_layer_coords(vm, l, x, y);
    call_layer(
        vm,
        l,
        "onDoubleClick",
        vec![Value::Integer(lx), Value::Integer(ly)],
    )
}

pub fn fire_mouse_down(
    vm: &mut Vm,
    owner: ObjId,
    x: i64,
    y: i64,
    mb: i64,
    flags: i64,
) -> Result<(), TjsThrow> {
    fire_mouse_move(vm, owner, x, y, flags)?;
    let capture = valid_capture(vm, owner);
    let hovered = if capture.is_some() {
        None
    } else {
        layer_at_valid(vm, owner, x, y)
    };
    let l = capture.or(hovered);
    if let Some(l) = l {
        let (lx, ly) = to_layer_coords(vm, l, x, y);
        vm.native_state_mut::<WindowState>(owner)?
            .release_capture_called = false;
        call_layer(
            vm,
            l,
            "onMouseDown",
            vec![
                Value::Integer(lx),
                Value::Integer(ly),
                Value::Integer(mb),
                Value::Integer(flags),
            ],
        )?;
        let no_capture = vm.native_state::<WindowState>(owner)?.release_capture_called;
        let cur_capture = vm.native_state::<WindowState>(owner)?.capture_layer;
        if cur_capture != Some(l) {
            release_capture(vm, owner)?;
            if !no_capture {
                // only capture if the layer still exists and belongs to us
                if vm.arena.get(l).is_some() {
                    vm.native_state_mut::<WindowState>(owner)?.capture_layer = Some(l);
                }
            }
        }
        mgr_set_hint(vm, owner, None, "")?;
    } else {
        release_capture(vm, owner)?;
    }
    Ok(())
}

pub fn fire_mouse_up(
    vm: &mut Vm,
    owner: ObjId,
    x: i64,
    y: i64,
    mb: i64,
    flags: i64,
) -> Result<(), TjsThrow> {
    let capture = valid_capture(vm, owner);
    let l = match capture {
        Some(c) => Some(c),
        None => layer_at_valid(vm, owner, x, y),
    };
    if let Some(l) = l {
        let (lx, ly) = to_layer_coords(vm, l, x, y);
        call_layer(
            vm,
            l,
            "onMouseUp",
            vec![
                Value::Integer(lx),
                Value::Integer(ly),
                Value::Integer(mb),
                Value::Integer(flags),
            ],
        )?;
        let any_button = (flags & (0x08 | 0x10 | 0x20 | 0x40)) != 0;
        if !any_button {
            release_capture(vm, owner)?;
            fire_mouse_move(vm, owner, x, y, flags)?;
        }
    }
    Ok(())
}

pub fn fire_mouse_move(
    vm: &mut Vm,
    owner: ObjId,
    x: i64,
    y: i64,
    flags: i64,
) -> Result<(), TjsThrow> {
    let (prev_sent, poschanged) = {
        let mut ws = vm.native_state_mut::<WindowState>(owner)?;
        let poschanged = ws.last_mouse_move_x != x || ws.last_mouse_move_y != y;
        ws.last_mouse_move_x = x;
        ws.last_mouse_move_y = y;
        (ws.last_mouse_sent, poschanged)
    };
    let prev_sent = prev_sent.filter(|&p| layer_valid(vm, p));
    let pick = |vm: &mut Vm| -> Result<Option<ObjId>, TjsThrow> {
        if let Some(c) = valid_capture(vm, owner) {
            Ok(Some(c))
        } else {
            Ok(layer_at_valid(vm, owner, x, y))
        }
    };
    let mut l = pick(vm)?;
    if prev_sent != l {
        if let Some(old) = prev_sent {
            call_layer(vm, old, "onMouseLeave", Vec::new())?;
        }
        l = pick(vm)?;
        if let Some(layer) = l {
            let host = crate::main::host::host_handle(vm);
            if let Some(h) = &host {
                h.borrow_mut().in_notifying_cursor_hint = true;
            }
            let r: Result<(), TjsThrow> = (|| {
                call_layer(vm, layer, "onMouseEnter", Vec::new())?;
                let ll = pick(vm)?;
                if Some(layer) != ll {
                    call_layer(vm, layer, "onMouseLeave", Vec::new())?;
                    l = ll;
                    if let Some(l2) = l {
                        call_layer(vm, l2, "onMouseEnter", Vec::new())?;
                    }
                }
                if let Some(cur) = l {
                    set_cursor_of_layer(vm, owner, cur)?;
                    set_hint_of_layer(vm, owner, cur)?;
                }
                Ok(())
            })();
            if let Some(h) = &host {
                h.borrow_mut().in_notifying_cursor_hint = false;
            }
            r?;
        }
        if l.is_none() {
            set_mouse_cursor(vm, owner, 0)?;
            mgr_set_hint(vm, owner, None, "")?;
        }
        vm.native_state_mut::<WindowState>(owner)?.last_mouse_sent = l;
    }
    if let Some(layer) = l {
        if poschanged {
            let (lx, ly) = to_layer_coords(vm, layer, x, y);
            call_layer(
                vm,
                layer,
                "onMouseMove",
                vec![Value::Integer(lx), Value::Integer(ly), Value::Integer(flags)],
            )?;
        }
    }
    Ok(())
}

pub fn fire_mouse_wheel(
    vm: &mut Vm,
    owner: ObjId,
    shift: i64,
    delta: i64,
    x: i64,
    y: i64,
) -> Result<(), TjsThrow> {
    let focused = vm
        .native_state::<WindowState>(owner)
        .ok()
        .and_then(|ws| ws.focused_layer);
    if let Some(f) = focused {
        let (lx, ly) = to_layer_coords(vm, f, x, y);
        call_layer(
            vm,
            f,
            "onMouseWheel",
            vec![
                Value::Integer(shift),
                Value::Integer(delta),
                Value::Integer(lx),
                Value::Integer(ly),
            ],
        )?;
    }
    Ok(())
}

/// `LayerManager::LeaveMouseFromTree`: if the layer currently receiving mouse
/// events is inside `root`, fire its onMouseLeave and clear the sent marker.
pub fn leave_mouse_from_tree(
    vm: &mut Vm,
    owner: ObjId,
    root: ObjId,
) -> Result<(), TjsThrow> {
    let last = vm
        .native_state::<WindowState>(owner)
        .ok()
        .and_then(|ws| ws.last_mouse_sent);
    if let Some(lay) = last {
        if crate::classes::layer_core::is_descendant_or_self(vm, lay, root) {
            vm.native_state_mut::<WindowState>(owner)?.last_mouse_sent = None;
            call_layer(vm, lay, "onMouseLeave", Vec::new())?;
        }
    }
    Ok(())
}

/// `LayerManager::ReleaseCaptureFromTree`: release mouse capture when the
/// captured layer belongs to `root`'s subtree.
pub fn release_capture_from_tree(
    vm: &mut Vm,
    owner: ObjId,
    root: ObjId,
) -> Result<(), TjsThrow> {
    let hit = {
        let ws = vm.native_state::<WindowState>(owner)?;
        ws.capture_layer
            .map(|c| crate::classes::layer_core::is_descendant_or_self(vm, c, root))
            .unwrap_or(false)
    };
    if hit {
        release_capture(vm, owner)?;
    }
    Ok(())
}

pub fn force_mouse_leave(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    let last = vm
        .native_state_mut::<WindowState>(owner)
        .ok()
        .and_then(|mut ws| ws.last_mouse_sent.take());
    if let Some(l) = last {
        call_layer(vm, l, "onMouseLeave", Vec::new())?;
    }
    Ok(())
}

pub fn mouse_out_of_window(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    let capture = vm
        .native_state::<WindowState>(owner)
        .ok()
        .and_then(|ws| ws.capture_layer);
    if capture.is_none() {
        fire_mouse_move(vm, owner, -1, -1, 0)?;
    }
    Ok(())
}

pub fn force_mouse_recheck(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    let (x, y) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.last_mouse_move_x, ws.last_mouse_move_y)
    };
    fire_mouse_move(vm, owner, x, y, 0)
}

// ---------------------------------------------------------------------------
// Touch
// ---------------------------------------------------------------------------

pub fn fire_touch_down(
    vm: &mut Vm,
    owner: ObjId,
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    id: u32,
) -> Result<(), TjsThrow> {
    release_touch_capture(vm, owner, id)?;
    let Some(l) = layer_at(vm, owner, x as i64, y as i64) else {
        return Ok(());
    };
    let (ox, oy) = crate::classes::layer_core::abs_origin(vm, l);
    let lx = x - ox as f64;
    let ly = y - oy as f64;
    call_layer(
        vm,
        l,
        "onTouchDown",
        vec![
            Value::Real(lx),
            Value::Real(ly),
            Value::Real(cx),
            Value::Real(cy),
            Value::Integer(id as i64),
        ],
    )?;
    if vm.arena.get(l).is_some() {
        set_touch_capture(vm, owner, id, l);
    }
    Ok(())
}

pub fn fire_touch_up(
    vm: &mut Vm,
    owner: ObjId,
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    id: u32,
) -> Result<(), TjsThrow> {
    let l = touch_capture_layer(vm, owner, id)
        .or_else(|| layer_at(vm, owner, x as i64, y as i64));
    if let Some(l) = l {
        let (ox, oy) = crate::classes::layer_core::abs_origin(vm, l);
        let lx = x - ox as f64;
        let ly = y - oy as f64;
        call_layer(
            vm,
            l,
            "onTouchUp",
            vec![
                Value::Real(lx),
                Value::Real(ly),
                Value::Real(cx),
                Value::Real(cy),
                Value::Integer(id as i64),
            ],
        )?;
        release_touch_capture(vm, owner, id)?;
    }
    Ok(())
}

pub fn fire_touch_move(
    vm: &mut Vm,
    owner: ObjId,
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    id: u32,
) -> Result<(), TjsThrow> {
    let l = touch_capture_layer(vm, owner, id)
        .or_else(|| layer_at(vm, owner, x as i64, y as i64));
    if let Some(l) = l {
        let (ox, oy) = crate::classes::layer_core::abs_origin(vm, l);
        let lx = x - ox as f64;
        let ly = y - oy as f64;
        call_layer(
            vm,
            l,
            "onTouchMove",
            vec![
                Value::Real(lx),
                Value::Real(ly),
                Value::Real(cx),
                Value::Real(cy),
                Value::Integer(id as i64),
            ],
        )?;
    }
    Ok(())
}

pub fn fire_touch_scaling(
    vm: &mut Vm,
    owner: ObjId,
    startdist: f64,
    curdist: f64,
    cx: f64,
    cy: f64,
    flag: i64,
) -> Result<(), TjsThrow> {
    if let Some(f) = vm.native_state::<WindowState>(owner)?.focused_layer {
        call_layer(
            vm,
            f,
            "onTouchScaling",
            vec![
                Value::Real(startdist),
                Value::Real(curdist),
                Value::Real(cx),
                Value::Real(cy),
                Value::Integer(flag),
            ],
        )?;
    }
    Ok(())
}

pub fn fire_touch_rotate(
    vm: &mut Vm,
    owner: ObjId,
    startangle: f64,
    curangle: f64,
    dist: f64,
    cx: f64,
    cy: f64,
    flag: i64,
) -> Result<(), TjsThrow> {
    if let Some(f) = vm.native_state::<WindowState>(owner)?.focused_layer {
        call_layer(
            vm,
            f,
            "onTouchRotate",
            vec![
                Value::Real(startangle),
                Value::Real(curangle),
                Value::Real(dist),
                Value::Real(cx),
                Value::Real(cy),
                Value::Integer(flag),
            ],
        )?;
    }
    Ok(())
}

pub fn fire_multi_touch(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if let Some(f) = vm.native_state::<WindowState>(owner)?.focused_layer {
        call_layer(vm, f, "onMultiTouch", Vec::new())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Keyboard
// ---------------------------------------------------------------------------

fn key_shift_ok(shift: i64) -> bool {
    shift & (SS_SHIFT | SS_ALT | SS_CTRL) == 0
}

pub fn fire_key_down(
    vm: &mut Vm,
    owner: ObjId,
    key: i64,
    shift: i64,
) -> Result<(), TjsThrow> {
    let (focused, primary) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.focused_layer, ws.primary_layer)
    };
    if let Some(f) = focused {
        if vm.arena.get(f).is_some() {
            call_layer(
                vm,
                f,
                "onKeyDown",
                vec![Value::Integer(key), Value::Integer(shift), Value::bool(true)],
            )?;
        }
    } else if let Some(p) = primary {
        default_key_down(vm, p, key, shift)?;
    }
    let _ = key_shift_ok(shift);
    Ok(())
}

pub fn fire_key_up(vm: &mut Vm, owner: ObjId, key: i64, shift: i64) -> Result<(), TjsThrow> {
    let (focused, primary) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.focused_layer, ws.primary_layer)
    };
    if let Some(f) = focused {
        if vm.arena.get(f).is_some() {
            call_layer(
                vm,
                f,
                "onKeyUp",
                vec![Value::Integer(key), Value::Integer(shift), Value::bool(true)],
            )?;
        }
    } else if let Some(p) = primary {
        default_key_up(vm, p, key, shift)?;
    }
    Ok(())
}

pub fn fire_key_press(vm: &mut Vm, owner: ObjId, key_code: i64) -> Result<(), TjsThrow> {
    let (focused, primary) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.focused_layer, ws.primary_layer)
    };
    if let Some(f) = focused {
        if vm.arena.get(f).is_some() {
            let s = char::from_u32(key_code as u32)
                .map(|c| c.to_string())
                .unwrap_or_default();
            call_layer(
                vm,
                f,
                "onKeyPress",
                vec![Value::string(s), Value::bool(true)],
            )?;
        }
    } else if let Some(p) = primary {
        default_key_press(vm, p, key_code)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Focus / modal / notifications
// ---------------------------------------------------------------------------

pub fn mgr_focus_next(vm: &mut Vm, owner: ObjId) -> Result<Option<ObjId>, TjsThrow> {
    let (focused, primary) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.focused_layer, ws.primary_layer)
    };
    let l = if let Some(f) = focused {
        get_next_focusable(vm, f)?
    } else if let Some(p) = primary {
        search_first_focusable(vm, p, false)
    } else {
        None
    };
    if let Some(c) = l {
        let _ = set_focus_to(vm, owner, Some(c), true)?;
    }
    Ok(l)
}

pub fn mgr_focus_prev(vm: &mut Vm, owner: ObjId) -> Result<Option<ObjId>, TjsThrow> {
    let (focused, primary) = {
        let ws = vm.native_state::<WindowState>(owner)?;
        (ws.focused_layer, ws.primary_layer)
    };
    let l = if let Some(f) = focused {
        get_prev_focusable(vm, f)?
    } else if let Some(p) = primary {
        search_first_focusable(vm, p, false)
    } else {
        None
    };
    if let Some(c) = l {
        let _ = set_focus_to(vm, owner, Some(c), false)?;
    }
    Ok(l)
}

/// Request that the owner redraws its layer tree (`NotifyLayerImageChange`).
pub fn mgr_notify_image_change(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        crate::classes::tree_owner::lto_refresh_bitmap(vm, owner)?;
        let _ = vm.call_method(Value::Object(owner), "onChangeLayerImage", Vec::new())?;
    } else if let Some(h) = crate::main::host::host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.need_render = true;
        hb.dirty = true;
    }
    Ok(())
}

/// Primary layer size changed (`NotifyLayerResize`).
pub fn mgr_notify_resize(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        crate::classes::tree_owner::lto_on_resize(vm, owner)?;
    }
    Ok(())
}

pub fn mgr_set_attention_point(
    vm: &mut Vm,
    owner: ObjId,
    layer: ObjId,
    x: i64,
    y: i64,
) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(
            Value::Object(owner),
            "onSetAttentionPoint",
            vec![Value::Object(owner), Value::Integer(x), Value::Integer(y)],
        )?;
        let _ = layer;
    }
    Ok(())
}

pub fn mgr_disable_attention_point(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(Value::Object(owner), "onDisableAttentionPoint", Vec::new())?;
    }
    Ok(())
}

pub fn mgr_set_ime_mode(vm: &mut Vm, owner: ObjId, mode: i64) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(
            Value::Object(owner),
            "onSetImeMode",
            vec![Value::Integer(mode)],
        )?;
    } else if let Ok(mut ws) = vm.native_state_mut::<WindowState>(owner) {
        ws.ime_mode = mode;
    }
    Ok(())
}

pub fn mgr_reset_ime_mode(vm: &mut Vm, owner: ObjId) -> Result<(), TjsThrow> {
    if is_lto(vm, owner) {
        let _ = vm.call_method(Value::Object(owner), "onResetImeMode", Vec::new())?;
    }
    Ok(())
}

#[allow(dead_code)]
fn _keep_enabled_reference(vm: &Vm, id: ObjId) -> bool {
    node_enabled(vm, id)
}
