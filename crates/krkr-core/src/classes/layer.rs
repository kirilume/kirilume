//! Layer native class (methods/properties/registration).


use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::font::{new_font_instance, FontState};
use crate::classes::layer_core::{
    abs_origin, blur_tree, node_enabled, node_focusable, node_visible,
    notify_enabled_changes, root_of, set_focus_to, snapshot_enabled,
};
use crate::classes::layer_methods::*;
use crate::classes::layer_methods::{get_next_focusable, get_prev_focusable};
use crate::classes::window::WindowState;
use crate::main::host::host_handle;

pub use crate::classes::layer_core::{
    composite_window, layer_at, poll_transitions, to_layer_coords, LayerState, LayerTransition,
};

fn mark_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn layer_finalize(vm: &mut Vm, this: ObjId) {
    // Reference `tTJSNI_BaseLayer::Invalidate`: part from the parent/window,
    // sever all children and invalidate the layer's font object.
    let Ok(st) = vm.native_state::<LayerState>(this) else {
        return;
    };
    let parent = st.parent;
    let window = st.window;
    let children = st.children.clone();
    let font_obj = st.font_obj;
    let is_primary = st.is_primary;
    if let Some(w) = window {
        if is_primary {
            let _ = set_focus_to(vm, w, None, true);
        } else {
            let _ = blur_tree(vm, this, w);
        }
        let _ = crate::classes::layer_input::release_capture_from_tree(vm, w, this);
        let still_focused = vm
            .native_state::<WindowState>(w)
            .map(|ws| ws.focused_layer == Some(this))
            .unwrap_or(false);
        if still_focused {
            if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
                ws.focused_layer = None;
            }
        }
    }
    if let Some(pid) = parent {
        if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
            pst.children.retain(|x| *x != this);
        }
    } else if let Some(w) = window {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
            ws.root_layers.retain(|x| *x != this);
            if ws.primary_layer == Some(this) {
                ws.primary_layer = None;
            }
        }
    }
    for cid in children {
        if let Ok(cst) = vm.native_state_mut::<LayerState>(cid) {
            if cst.parent == Some(this) {
                cst.parent = None;
            }
        }
    }
    if let Ok(st) = vm.native_state_mut::<LayerState>(this) {
        st.children.clear();
        st.parent = None;
        st.visible = false;
    }
    if let Some(fo) = font_obj {
        let _ = vm.invalidate(Value::Object(fo));
    }
}

pub fn layer_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let window = args
        .first()
        .and_then(|v| v.as_object())
        .map(|id| vm.deref_self_bound(id));
    let parent = args
        .get(1)
        .and_then(|v| v.as_object())
        .map(|id| vm.deref_self_bound(id));
    if let Some(pid) = parent {
        if vm.native_state::<LayerState>(pid).is_err() {
            return Err(TjsThrow::error("please specify a layer"));
        }
    }
    let mut win = window;
    if win.is_none() {
        if let Some(pid) = parent {
            win = vm.native_state::<LayerState>(pid)?.window;
        }
    }
    let is_primary = parent.is_none();
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.owner = Some(this);
        st.window = win;
        st.action_owner = win;
        st.parent = parent;
        st.is_primary = is_primary;
        if is_primary {
            st.layer_type = 1;
            st.hit_threshold = 0;
            st.visible = true;
            st.opacity = 255;
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.layers.push(this);
        // A new layer often replaces a script reference to an older layer
        // (e.g. `SPR_COVER = new Sprite(...)`). Parent/child links are not
        // script references, so sweep unreachable layers at the next idle
        // poll to run their finalizers (detach from the parent) promptly,
        // matching TJS2 refcount destruction.
        hb.timer_gc_requested = true;
    }
    if let Some(pid) = parent {
        crate::classes::layer_core::add_child_end(vm, pid, this);
    } else if let Some(w) = win {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
            // Multiple top-level roots (reference extra LayerManagers, e.g.
            // ZoomView) keep the first root as the window's primary layer.
            if ws.primary_layer.is_none() {
                ws.primary_layer = Some(this);
            }
            if !ws.root_layers.contains(&this) {
                ws.root_layers.push(this);
            }
        }
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

fn layer_get_parent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<LayerState>(this)?.parent {
        Some(p) => Ok(Value::Object(p)),
        // Reference returns a NULL object variant (TJS `null`), not `void`.
        None => Ok(Value::Null),
    }
}

fn layer_set_parent(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let newp = val.as_object().map(|id| vm.deref_self_bound(id));
    if let Some(np) = newp {
        if np == this {
            return Err(TjsThrow::error("cannot set self as parent"));
        }
        if vm.native_state::<LayerState>(np).is_err() {
            return Err(TjsThrow::error("please specify a layer"));
        }
        // cannot create a cycle
        let mut cur = Some(np);
        while let Some(c) = cur {
            if c == this {
                return Err(TjsThrow::error("cannot set parent to descendant"));
            }
            cur = vm.native_state::<LayerState>(c).ok().and_then(|s| s.parent);
        }
    }
    let (oldp, win) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.parent, st.window)
    };
    if newp != oldp {
        if let Some(w) = win {
            let _ = blur_tree(vm, this, w);
            let _ = crate::classes::layer_input::release_capture_from_tree(vm, w, this);
        }
    }
    if let Some(op) = oldp {
        if let Ok(pst) = vm.native_state_mut::<LayerState>(op) {
            pst.children.retain(|x| *x != this);
        }
    } else if let Some(w) = win {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
            ws.root_layers.retain(|x| *x != this);
        }
    }
    if let Some(np) = newp {
        crate::classes::layer_core::add_child_end(vm, np, this);
    } else if let Some(w) = win {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
            ws.root_layers.push(this);
        }
    }
    let new_win = newp.and_then(|p| vm.native_state::<LayerState>(p).ok().and_then(|s| s.window)).or(win);
    let st = vm.native_state_mut::<LayerState>(this)?;
    st.parent = newp;
    st.is_primary = newp.is_none();
    st.window = new_win;
    st.action_owner = new_win;
    mark_render(vm);
    Ok(())
}

fn layer_get_children(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let kids: Vec<ObjId> = vm.native_state::<LayerState>(this)?.children.clone();
    let items: Vec<Value> = kids.into_iter().map(Value::Object).collect();
    Ok(tjs2::new_array(vm, items))
}

fn layer_get_order(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let p = vm.native_state::<LayerState>(this)?.parent;
    if let Some(pid) = p {
        if let Ok(pst) = vm.native_state::<LayerState>(pid) {
            if let Some(pos) = pst.children.iter().position(|x| *x == this) {
                return Ok(Value::Integer(pos as i64));
            }
        }
    }
    Ok(Value::Integer(0))
}

fn layer_set_order(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let idx = tjs2::ops::to_integer(&val);
    if vm.native_state::<LayerState>(this)?.parent.is_none() {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    }
    let pid = vm.native_state::<LayerState>(this)?.parent.unwrap();
    if vm.native_state::<LayerState>(this)?.parent.is_some() {
        // disable absolute mode on parent
        if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
            pst.absolute_order_mode = false;
        }
    }
    let pst = vm.native_state_mut::<LayerState>(pid)?;
    if let Some(pos) = pst.children.iter().position(|x| *x == this) {
        pst.children.remove(pos);
    }
    let len = pst.children.len() as i64;
    let idx = idx.clamp(0, len) as usize;
    pst.children.insert(idx, this);
    mark_render(vm);
    Ok(())
}

fn layer_get_absolute(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let p = vm.native_state::<LayerState>(this)?.parent;
    if let Some(pid) = p {
        if let Ok(pst) = vm.native_state::<LayerState>(pid) {
            if pst.absolute_order_mode {
                let idx = vm.native_state::<LayerState>(this)?.absolute_order_index;
                return Ok(Value::Integer(idx));
            }
        }
    }
    layer_get_order(vm, this)
}

fn layer_set_absolute(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let idx = tjs2::ops::to_integer(&val);
    let Some(pid) = vm.native_state::<LayerState>(this)?.parent else {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    };
    {
        let (mode, kids) = {
            let pst = vm.native_state::<LayerState>(pid)?;
            (pst.absolute_order_mode, pst.children.clone())
        };
        if !mode {
            {
                let pst = vm.native_state_mut::<LayerState>(pid)?;
                pst.absolute_order_mode = true;
            }
            for (i, c) in kids.iter().enumerate() {
                if let Ok(cs) = vm.native_state_mut::<LayerState>(*c) {
                    cs.absolute_order_index = i as i64;
                }
            }
        }
        let Some(from) = kids.iter().position(|x| *x == this) else {
            return Ok(());
        };
        let mut to = 0i64;
        for c in kids.iter() {
            let a = vm
                .native_state::<LayerState>(*c)
                .map(|s| s.absolute_order_index)
                .unwrap_or(0);
            if a >= idx {
                break;
            }
            to += 1;
        }
        if (from as i64) < to {
            to -= 1;
        }
        let last = kids.len().saturating_sub(1) as i64;
        let to = to.clamp(0, last.max(0)) as usize;
        if from != to {
            let pst = vm.native_state_mut::<LayerState>(pid)?;
            let c = pst.children.remove(from);
            let to = to.min(pst.children.len());
            pst.children.insert(to, c);
        }
    }
    vm.native_state_mut::<LayerState>(this)?.absolute_order_index = idx;
    mark_render(vm);
    Ok(())
}

fn layer_get_absolute_order_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.absolute_order_mode))
}

fn layer_set_absolute_order_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.absolute_order_mode != b {
        st.absolute_order_mode = b;
        if b {
            let kids = st.children.clone();
            let mut updates = Vec::new();
            for (i, c) in kids.iter().enumerate() {
                updates.push((*c, i as i64));
            }
            for (c, i) in updates {
                if let Ok(cs) = vm.native_state_mut::<LayerState>(c) {
                    cs.absolute_order_index = i;
                }
            }
        }
    }
    Ok(())
}

fn layer_get_visible(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.visible))
}

fn layer_set_visible(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::truthy(&val);
    let (old, win, is_primary) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.visible, st.window, st.is_primary)
    };
    if old == v {
        return Ok(());
    }
    if is_primary && !v {
        return Err(TjsThrow::error("cannot set primary layer invisible"));
    }
    vm.native_state_mut::<LayerState>(this)?.visible = v;
    if !v {
        if let Some(w) = win {
            let _ = blur_tree(vm, this, w)?;
        }
    }
    mark_render(vm);
    Ok(())
}

fn layer_get_node_visible(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(node_visible(vm, this)))
}

fn layer_get_cached(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.cached))
}
fn layer_set_cached(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.cached = tjs2::ops::truthy(&val);
    Ok(())
}

fn layer_get_opacity(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.opacity))
}
fn layer_set_opacity(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.opacity = tjs2::ops::to_integer(&val);
    mark_render(vm);
    Ok(())
}

fn layer_get_window(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<LayerState>(this)?.window {
        Some(w) => Ok(Value::Object(w)),
        None => Ok(Value::Void),
    }
}

fn layer_get_is_primary(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.is_primary))
}

macro_rules! layer_i64_prop {
    ($g:ident, $s:ident, $f:ident) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer(vm.native_state::<LayerState>(this)?.$f))
        }
        fn $s(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let v = tjs2::ops::to_integer(&val);
            vm.native_state_mut::<LayerState>(this)?.$f = v;
            mark_render(vm);
            Ok(())
        }
    };
}

layer_i64_prop!(layer_get_left, layer_set_left, left);
layer_i64_prop!(layer_get_top, layer_set_top, top);

fn layer_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.width))
}
fn layer_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&val).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let h = st.height;
    st.apply_set_size(w, h);
    mark_render(vm);
    Ok(())
}
fn layer_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.height))
}
fn layer_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&val).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let w = st.width;
    st.apply_set_size(w, h);
    mark_render(vm);
    Ok(())
}

fn layer_get_image_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.image_left))
}
fn layer_set_image_left(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if v > 0 || st.image_width + v < st.width {
        return Err(TjsThrow::error("invalid image position"));
    }
    st.image_left = v;
    mark_render(vm);
    Ok(())
}
fn layer_get_image_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.image_top))
}
fn layer_set_image_top(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if v > 0 || st.image_height + v < st.height {
        return Err(TjsThrow::error("invalid image position"));
    }
    st.image_top = v;
    mark_render(vm);
    Ok(())
}
fn layer_get_image_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.image_width))
}
fn layer_set_image_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&val).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if w == st.image_width {
        return Ok(());
    }
    if w < st.width {
        st.image_left = 0;
        st.width = w;
    }
    if w + st.image_left < st.width {
        st.image_left = st.width - w;
    }
    let h = st.image_height;
    st.apply_image_size(w, h);
    st.touch_image();
    mark_render(vm);
    Ok(())
}
fn layer_get_image_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.image_height))
}
fn layer_set_image_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&val).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if h == st.image_height {
        return Ok(());
    }
    if h < st.height {
        st.image_top = 0;
        st.height = h;
    }
    if h + st.image_top < st.height {
        st.image_top = st.height - h;
    }
    let w = st.image_width;
    st.apply_image_size(w, h);
    st.touch_image();
    mark_render(vm);
    Ok(())
}

fn layer_get_type(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.layer_type))
}
fn layer_set_type(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let t = tjs2::ops::to_integer(&val);
    vm.native_state_mut::<LayerState>(this)?.layer_type = t;
    mark_render(vm);
    Ok(())
}
fn layer_get_face(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.face))
}
fn layer_set_face(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let f = tjs2::ops::to_integer(&val);
    vm.native_state_mut::<LayerState>(this)?.face = f;
    mark_render(vm);
    Ok(())
}
fn layer_get_hold_alpha(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.hold_alpha))
}
fn layer_set_hold_alpha(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.hold_alpha = tjs2::ops::truthy(&val);
    Ok(())
}

fn layer_get_clip_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.clip_bounds().0))
}
fn layer_set_clip_left(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let left = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (l, top, right, bottom) = st.clip_bounds();
    st.set_clip_rect(left, top, right - l, bottom - top);
    Ok(())
}
fn layer_get_clip_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.clip_bounds().1))
}
fn layer_set_clip_top(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let top = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (left, t, right, bottom) = st.clip_bounds();
    st.set_clip_rect(left, top, right - left, bottom - t);
    Ok(())
}
fn layer_get_clip_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (l, _, r, _) = vm.native_state::<LayerState>(this)?.clip_bounds();
    Ok(Value::Integer(r - l))
}
fn layer_set_clip_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let width = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (left, top, _, bottom) = st.clip_bounds();
    st.set_clip_rect(left, top, width, bottom - top);
    Ok(())
}
fn layer_get_clip_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (_, t, _, b) = vm.native_state::<LayerState>(this)?.clip_bounds();
    Ok(Value::Integer(b - t))
}
fn layer_set_clip_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let height = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (left, top, right, _) = st.clip_bounds();
    st.set_clip_rect(left, top, right - left, height);
    Ok(())
}

fn layer_get_image_modified(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.image_modified))
}
fn layer_set_image_modified(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.image_modified = tjs2::ops::truthy(&val);
    Ok(())
}

fn layer_get_hit_type(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.hit_type))
}
fn layer_set_hit_type(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.hit_type = tjs2::ops::to_integer(&val);
    Ok(())
}
fn layer_get_hit_threshold(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.hit_threshold))
}
fn layer_set_hit_threshold(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.hit_threshold = tjs2::ops::to_integer(&val);
    Ok(())
}

fn layer_get_cursor(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.cursor))
}
fn layer_set_cursor(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let cur = match &val {
        Value::String(s) => {
            // storage cursor: encode as a negative hash so it has a stable int
            let mut h: i64 = 1000003;
            for b in s.bytes() {
                h = h.wrapping_mul(131).wrapping_add(b as i64);
            }
            -(h.rem_euclid(1_000_000) + 1000)
        }
        _ => tjs2::ops::to_integer(&val),
    };
    vm.native_state_mut::<LayerState>(this)?.cursor = cur;
    crate::classes::layer_input::notify_cursor_change(vm, this)?;
    Ok(())
}
fn layer_get_cursor_x(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let owner = vm.native_state::<LayerState>(this)?.window;
    let (mx, _) = match owner {
        Some(o) => crate::classes::layer_input::mgr_get_cursor_pos(vm, o)?,
        None => (0, 0),
    };
    let (ox, _) = abs_origin(vm, this);
    Ok(Value::Integer(mx - ox))
}
fn layer_get_cursor_y(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let owner = vm.native_state::<LayerState>(this)?.window;
    let (_, my) = match owner {
        Some(o) => crate::classes::layer_input::mgr_get_cursor_pos(vm, o)?,
        None => (0, 0),
    };
    let (_, oy) = abs_origin(vm, this);
    Ok(Value::Integer(my - oy))
}
fn layer_set_cursor_x(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let x = tjs2::ops::to_integer(&val);
    vm.native_state_mut::<LayerState>(this)?.cursor_x_work = x;
    Ok(())
}
fn layer_set_cursor_y(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let y = tjs2::ops::to_integer(&val);
    let (owner, x_work) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.window, st.cursor_x_work)
    };
    let (ox, oy) = abs_origin(vm, this);
    if let Some(o) = owner {
        crate::classes::layer_input::mgr_set_cursor_pos(vm, o, x_work + ox, y + oy)?;
    }
    Ok(())
}

fn layer_get_hint(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<LayerState>(this)?.hint.clone()))
}
fn layer_set_hint(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.hint = s;
        st.show_parent_hint = false;
        st.ignore_hint_sensing = false;
    }
    crate::classes::layer_input::notify_hint_change(vm, this)?;
    Ok(())
}
fn layer_get_show_parent_hint(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.show_parent_hint))
}
fn layer_set_show_parent_hint(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.show_parent_hint = tjs2::ops::truthy(&val);
    Ok(())
}
fn layer_get_ignore_hint(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.ignore_hint_sensing))
}
fn layer_set_ignore_hint(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.ignore_hint_sensing = tjs2::ops::truthy(&val);
    Ok(())
}

fn layer_get_focusable(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.focusable))
}
fn layer_set_focusable(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let (was_focusable, win, is_focused) = {
        let st = vm.native_state::<LayerState>(this)?;
        (node_focusable(vm, this), st.window, st.focused)
    };
    vm.native_state_mut::<LayerState>(this)?.focusable = b;
    let now_focusable = node_focusable(vm, this);
    if was_focusable && !now_focusable && is_focused {
        if let Some(w) = win {
            let next = get_next_focusable(vm, this)?;
            let _ = set_focus_to(vm, w, next, true)?;
        }
    }
    Ok(())
}
fn layer_get_prev_focusable(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let res = get_prev_focusable(vm, this)?;
    Ok(match res {
        Some(id) => Value::Object(id),
        None => Value::Void,
    })
}
fn layer_get_next_focusable(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let res = get_next_focusable(vm, this)?;
    Ok(match res {
        Some(id) => Value::Object(id),
        None => Value::Void,
    })
}
fn layer_get_join_focus_chain(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.join_focus_chain))
}
fn layer_set_join_focus_chain(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.join_focus_chain = tjs2::ops::truthy(&val);
    Ok(())
}
fn layer_get_node_focusable(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(node_focusable(vm, this)))
}
fn layer_get_focused(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<LayerState>(this)?;
    let focused = match st.window {
        Some(w) => vm
            .native_state::<WindowState>(w)
            .map(|ws| ws.focused_layer == Some(this))
            .unwrap_or(st.focused),
        None => st.focused,
    };
    Ok(Value::bool(focused))
}
fn layer_set_focused(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let win = vm.native_state::<LayerState>(this)?.window;
    let Some(win) = win else {
        return Ok(());
    };
    if b {
        let _ = set_focus_to(vm, win, Some(this), true)?;
    } else if vm.native_state::<WindowState>(win)?.focused_layer == Some(this) {
        let _ = set_focus_to(vm, win, None, true)?;
    }
    Ok(())
}
fn layer_get_enabled(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.enabled))
}
fn layer_set_enabled(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let (old, win) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.enabled, st.window)
    };
    if old == b {
        return Ok(());
    }
    let before = snapshot_enabled(vm, root_of(vm, this));
    vm.native_state_mut::<LayerState>(this)?.enabled = b;
    if let Some(w) = win {
        if !b {
            let _ = blur_tree(vm, this, w)?;
        }
    }
    let _ = notify_enabled_changes(vm, &before);
    Ok(())
}
fn layer_get_node_enabled(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(node_enabled(vm, this)))
}

fn layer_get_attention_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.attention_left))
}
fn layer_set_attention_left(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.attention_left = tjs2::ops::to_integer(&val);
    Ok(())
}
fn layer_get_attention_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.attention_top))
}
fn layer_set_attention_top(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.attention_top = tjs2::ops::to_integer(&val);
    Ok(())
}
fn layer_get_use_attention(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.use_attention))
}
fn layer_set_use_attention(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.use_attention = tjs2::ops::truthy(&val);
    Ok(())
}
fn layer_get_ime_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.ime_mode))
}
fn layer_set_ime_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.ime_mode = tjs2::ops::to_integer(&val);
    Ok(())
}
fn layer_get_call_on_paint(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<LayerState>(this)?.call_on_paint))
}
fn layer_set_call_on_paint(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.call_on_paint = tjs2::ops::truthy(&val);
    Ok(())
}

fn layer_get_font(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let existing = vm.native_state::<LayerState>(this)?.font_obj;
    if let Some(f) = existing {
        if vm.arena.get(f).is_some() {
            // Reference `*result = tTJSVariant(dsp, dsp)`: the font value
            // carries ObjThis = the font object itself, so member writes like
            // `layer.font.face = ...` run property hooks with the font as this.
            return Ok(vm.self_bound(f));
        }
    }
    let f = new_font_instance(vm)?;
    if let Some(h) = host_handle(vm) {
        let face = h.borrow().default_face.clone();
        if let Some(face) = face {
            if let Ok(fst) = vm.native_state_mut::<FontState>(f) {
                if fst.face.is_empty() {
                    fst.face = face;
                }
            }
        }
    }
    vm.native_state_mut::<LayerState>(this)?.font_obj = Some(f);
    Ok(vm.self_bound(f))
}

fn layer_get_name(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<LayerState>(this)?.name.clone()))
}
fn layer_set_name(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.name = tjs2::ops::to_string(&val);
    Ok(())
}
fn layer_get_neutral_color(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<LayerState>(this)?.neutral_color))
}
fn layer_set_neutral_color(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<LayerState>(this)?.neutral_color = tjs2::ops::to_integer(&val);
    Ok(())
}
fn layer_get_has_image(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<LayerState>(this)?;
    Ok(Value::bool(st.image_width > 0 && st.image_height > 0))
}
fn layer_set_has_image(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if b {
        if st.image_width <= 0 || st.image_height <= 0 {
            let w = st.width.max(1);
            let h = st.height.max(1);
            st.resize_image(w, h);
            st.image_left = 0;
            st.image_top = 0;
            st.image_width = w;
            st.image_height = h;
        }
    } else {
        st.pixels.clear();
        st.image_width = 0;
        st.image_height = 0;
        st.has_province = false;
        st.province.clear();
    }
    st.touch_image();
    mark_render(vm);
    Ok(())
}

fn layer_get_image_buffer(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn layer_get_image_pitch(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<LayerState>(this)?;
    Ok(Value::Integer(if st.image_width > 0 {
        st.image_width * 4
    } else {
        0
    }))
}
fn layer_get_province_pitch(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<LayerState>(this)?;
    Ok(Value::Integer(if st.has_province {
        st.province_w
    } else {
        0
    }))
}

// ---------------------------------------------------------------------------
// Class registration
// ---------------------------------------------------------------------------

native_class! {
    class LayerImpl: LAYER_CLASS {
        name: "Layer";
        state: LayerState;
        construct: layer_construct;
        finalize: layer_finalize;
        members: {
            (method "finalize" => layer_noop),
            (method "moveBefore" => layer_move_before),
            (method "moveBehind" => layer_move_behind),
            (method "bringToBack" => layer_bring_to_back),
            (method "bringToFront" => layer_bring_to_front),
            (method "saveLayerImage" => layer_save_layer_image),
            (method "loadImages" => layer_load_images),
            (method "loadProvinceImage" => layer_load_province_image),
            (method "getMainPixel" => layer_get_main_pixel),
            (method "setMainPixel" => layer_set_main_pixel),
            (method "getMaskPixel" => layer_get_mask_pixel),
            (method "setMaskPixel" => layer_set_mask_pixel),
            (method "getProvincePixel" => layer_get_province_pixel),
            (method "setProvincePixel" => layer_set_province_pixel),
            (method "getLayerAt" => layer_get_layer_at),
            (method "setPos" => layer_set_pos),
            (method "setSize" => layer_set_size),
            (method "setSizeToImageSize" => layer_set_size_to_image_size),
            (method "setImagePos" => layer_set_image_pos),
            (method "setImageSize" => layer_set_image_size),
            (method "independMainImage" => layer_noop),
            (method "independProvinceImage" => layer_noop),
            (method "setClip" => layer_set_clip),
            (method "fillRect" => layer_fill_rect),
            (method "colorRect" => layer_color_rect),
            (method "drawText" => layer_draw_text),
            (method "drawGlyph" => layer_draw_glyph),
            (method "piledCopy" => layer_piled_copy),
            (method "copyRect" => layer_copy_rect),
            (method "pileRect" => layer_pile_rect),
            (method "blendRect" => layer_blend_rect),
            (method "copy9Patch" => layer_copy9patch),
            (method "operateRect" => layer_operate_rect),
            (method "stretchCopy" => layer_stretch_copy),
            (method "stretchPile" => layer_stretch_pile),
            (method "stretchBlend" => layer_stretch_blend),
            (method "operateStretch" => layer_operate_stretch),
            (method "affineCopy" => layer_affine_copy),
            (method "affinePile" => layer_affine_pile),
            (method "affineBlend" => layer_affine_blend),
            (method "operateAffine" => layer_operate_affine),
            (method "doBoxBlur" => layer_do_box_blur),
            (method "adjustGamma" => layer_adjust_gamma),
            (method "doGrayScale" => layer_do_gray_scale),
            (method "flipLR" => layer_flip_lr),
            (method "flipUD" => layer_flip_ud),
            (method "convertType" => layer_convert_type),
            (method "update" => layer_update),
            (method "setCursorPos" => layer_set_cursor_pos),
            (method "releaseCapture" => layer_release_capture),
            (method "releaseTouchCapture" => layer_release_touch_capture),
            (method "focus" => layer_focus),
            (method "focusPrev" => layer_focus_prev),
            (method "focusNext" => layer_focus_next),
            (method "setMode" => layer_set_mode),
            (method "removeMode" => layer_remove_mode),
            (method "setAttentionPos" => layer_set_attention_pos),
            (method "beginTransition" => layer_begin_transition),
            (method "stopTransition" => layer_stop_transition),
            (method "assignImages" => layer_assign_images),
            (method "dump" => layer_dump),
            (method "copyToBitmapFromMainImage" => layer_copy_to_bitmap),
            (method "copyFromBitmapToMainImage" => layer_copy_from_bitmap),
            (method "onHitTest" => ev_on_hit_test),
            (method "onClick" => ev_on_click),
            (method "onDoubleClick" => ev_on_double_click),
            (method "onMouseDown" => ev_on_mouse_down),
            (method "onMouseUp" => ev_on_mouse_up),
            (method "onMouseMove" => ev_on_mouse_move),
            (method "onMouseEnter" => ev_on_mouse_enter),
            (method "onMouseLeave" => ev_on_mouse_leave),
            (method "onTouchDown" => ev_on_touch_down),
            (method "onTouchUp" => ev_on_touch_up),
            (method "onTouchMove" => ev_on_touch_move),
            (method "onTouchScaling" => ev_on_touch_scaling),
            (method "onTouchRotate" => ev_on_touch_rotate),
            (method "onMultiTouch" => ev_on_multi_touch),
            (method "onBlur" => ev_on_blur),
            (method "onFocus" => ev_on_focus),
            (method "onNodeEnabled" => ev_on_node_enabled),
            (method "onNodeDisabled" => ev_on_node_disabled),
            (method "onKeyDown" => ev_on_key_down),
            (method "onKeyUp" => ev_on_key_up),
            (method "onKeyPress" => ev_on_key_press),
            (method "onMouseWheel" => ev_on_mouse_wheel),
            (method "onSearchPrevFocusable" => ev_on_search_prev_focusable),
            (method "onSearchNextFocusable" => ev_on_search_next_focusable),
            (method "onBeforeFocus" => ev_on_before_focus),
            (method "onPaint" => ev_on_paint),
            (method "onTransitionCompleted" => ev_on_transition_completed),
            (static method "fetchImageSize" => layer_fetch_image_size),
            (getter "parent" => layer_get_parent),
            (setter "parent" => layer_set_parent),
            (getter "children" => layer_get_children),
            (getter "order" => layer_get_order),
            (setter "order" => layer_set_order),
            (getter "absolute" => layer_get_absolute),
            (setter "absolute" => layer_set_absolute),
            (getter "absoluteOrderMode" => layer_get_absolute_order_mode),
            (setter "absoluteOrderMode" => layer_set_absolute_order_mode),
            (getter "visible" => layer_get_visible),
            (setter "visible" => layer_set_visible),
            (getter "cached" => layer_get_cached),
            (setter "cached" => layer_set_cached),
            (getter "nodeVisible" => layer_get_node_visible),
            (getter "opacity" => layer_get_opacity),
            (setter "opacity" => layer_set_opacity),
            (getter "window" => layer_get_window),
            (getter "isPrimary" => layer_get_is_primary),
            (getter "left" => layer_get_left),
            (setter "left" => layer_set_left),
            (getter "top" => layer_get_top),
            (setter "top" => layer_set_top),
            (getter "width" => layer_get_width),
            (setter "width" => layer_set_width),
            (getter "height" => layer_get_height),
            (setter "height" => layer_set_height),
            (getter "imageLeft" => layer_get_image_left),
            (setter "imageLeft" => layer_set_image_left),
            (getter "imageTop" => layer_get_image_top),
            (setter "imageTop" => layer_set_image_top),
            (getter "imageWidth" => layer_get_image_width),
            (setter "imageWidth" => layer_set_image_width),
            (getter "imageHeight" => layer_get_image_height),
            (setter "imageHeight" => layer_set_image_height),
            (getter "type" => layer_get_type),
            (setter "type" => layer_set_type),
            (getter "face" => layer_get_face),
            (setter "face" => layer_set_face),
            (getter "holdAlpha" => layer_get_hold_alpha),
            (setter "holdAlpha" => layer_set_hold_alpha),
            (getter "clipLeft" => layer_get_clip_left),
            (setter "clipLeft" => layer_set_clip_left),
            (getter "clipTop" => layer_get_clip_top),
            (setter "clipTop" => layer_set_clip_top),
            (getter "clipWidth" => layer_get_clip_width),
            (setter "clipWidth" => layer_set_clip_width),
            (getter "clipHeight" => layer_get_clip_height),
            (setter "clipHeight" => layer_set_clip_height),
            (getter "imageModified" => layer_get_image_modified),
            (setter "imageModified" => layer_set_image_modified),
            (getter "hitType" => layer_get_hit_type),
            (setter "hitType" => layer_set_hit_type),
            (getter "hitThreshold" => layer_get_hit_threshold),
            (setter "hitThreshold" => layer_set_hit_threshold),
            (getter "cursor" => layer_get_cursor),
            (setter "cursor" => layer_set_cursor),
            (getter "cursorDefault" => layer_get_cursor),
            (setter "cursorDefault" => layer_set_cursor),
            (getter "cursorX" => layer_get_cursor_x),
            (setter "cursorX" => layer_set_cursor_x),
            (getter "cursorY" => layer_get_cursor_y),
            (setter "cursorY" => layer_set_cursor_y),
            (getter "hint" => layer_get_hint),
            (setter "hint" => layer_set_hint),
            (getter "showParentHint" => layer_get_show_parent_hint),
            (setter "showParentHint" => layer_set_show_parent_hint),
            (getter "ignoreHintSensing" => layer_get_ignore_hint),
            (setter "ignoreHintSensing" => layer_set_ignore_hint),
            (getter "focusable" => layer_get_focusable),
            (setter "focusable" => layer_set_focusable),
            (getter "prevFocusable" => layer_get_prev_focusable),
            (getter "nextFocusable" => layer_get_next_focusable),
            (getter "previousFocusable" => layer_get_prev_focusable),
            (getter "joinFocusChain" => layer_get_join_focus_chain),
            (setter "joinFocusChain" => layer_set_join_focus_chain),
            (getter "nodeFocusable" => layer_get_node_focusable),
            (getter "focused" => layer_get_focused),
            (setter "focused" => layer_set_focused),
            (getter "enabled" => layer_get_enabled),
            (setter "enabled" => layer_set_enabled),
            (getter "nodeEnabled" => layer_get_node_enabled),
            (getter "attentionLeft" => layer_get_attention_left),
            (setter "attentionLeft" => layer_set_attention_left),
            (getter "attentionTop" => layer_get_attention_top),
            (setter "attentionTop" => layer_set_attention_top),
            (getter "useAttention" => layer_get_use_attention),
            (setter "useAttention" => layer_set_use_attention),
            (getter "imeMode" => layer_get_ime_mode),
            (setter "imeMode" => layer_set_ime_mode),
            (getter "callOnPaint" => layer_get_call_on_paint),
            (setter "callOnPaint" => layer_set_call_on_paint),
            (getter "font" => layer_get_font),
            (getter "name" => layer_get_name),
            (setter "name" => layer_set_name),
            (getter "neutralColor" => layer_get_neutral_color),
            (setter "neutralColor" => layer_set_neutral_color),
            (getter "hasImage" => layer_get_has_image),
            (setter "hasImage" => layer_set_has_image),
            (getter "mainImageBuffer" => layer_get_image_buffer),
            (getter "mainImageBufferForWrite" => layer_get_image_buffer),
            (getter "mainImageBufferPitch" => layer_get_image_pitch),
            (getter "provinceImageBuffer" => layer_get_image_buffer),
            (getter "provinceImageBufferForWrite" => layer_get_image_buffer),
            (getter "provinceImageBufferPitch" => layer_get_province_pitch),
        }
    }
}
