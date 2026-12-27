//! BitmapLayerTreeOwner: a headless layer tree owner backed by a Bitmap.
//!
//! Mirrors `core/script/tjsNativeBitmapLayerTreeOwner.cpp` and
//! `tTVPLayerTreeOwner`: the owner renders its layer tree into a Bitmap
//! object and receives synthetic input through its `fire*` methods.

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::bitmap::BitmapState;
use crate::classes::layer_core::{
    layer_state, render_cache_raw, set_focus_to, window_root_layers, LayerState,
};
use crate::classes::layer_input as li;
use crate::classes::window::WindowState;
use crate::classes::layer_methods::arg_real;
use crate::main::host::arg_i64;
use crate::render;

#[derive(Clone, Default)]
pub struct BitmapLayerTreeOwnerState {
    pub bitmap: Option<ObjId>,
}

fn lto_construct(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let bmp = vm.new_native_instance(
        &crate::classes::bitmap::BITMAP_CLASS,
        Box::new(BitmapState {
            width: 1,
            height: 1,
            pixels: vec![0u8; 4],
            independent: false,
            loading: false,
            bpp: 32,
        }),
    )?;
    vm.native_state_mut::<BitmapLayerTreeOwnerState>(this)?
        .bitmap = Some(bmp);
    // Attach the shared layer-tree-owner state (root layers, focus, modal
    // stack, capture, ...).
    vm.attach_native_component(this, &BITMAP_LAYER_TREE_OWNER_CLASS, Box::new(WindowState::default()))?;
    Ok(Value::Void)
}

impl tjs2::NativeState for BitmapLayerTreeOwnerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(b) = self.bitmap {
            out.push(b);
        }
    }
}

fn primary_size(vm: &Vm, this: ObjId) -> (i64, i64) {
    let Some(p) = vm
        .native_state::<WindowState>(this)
        .ok()
        .and_then(|ws| ws.primary_layer)
    else {
        return (0, 0);
    };
    match layer_state(vm, p) {
        Some(st) => (st.width.max(0), st.height.max(0)),
        None => (0, 0),
    }
}

/// Composite the owner's layer tree into its bitmap (the original copies the
/// rendered primary layer into the bitmap via `NotifyBitmapCompleted`).
pub fn lto_refresh_bitmap(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let Some(bmp) = vm
        .native_state::<BitmapLayerTreeOwnerState>(this)
        .ok()
        .and_then(|s| s.bitmap)
    else {
        return Ok(());
    };
    if vm.arena.get(bmp).is_none() {
        return Ok(());
    }
    let (pw, ph) = primary_size(vm, this);
    let mut out = vec![0u8; (pw.max(0) * ph.max(0) * 4) as usize];
    if pw > 0 && ph > 0 {
        let roots = window_root_layers(vm, this);
        for r in roots {
            let Ok(rst) = vm.native_state::<LayerState>(r) else {
                continue;
            };
            let (left, top, rtype, rop, visible) = (
                rst.left,
                rst.top,
                rst.layer_type,
                rst.opacity.clamp(0, 255) as u32,
                rst.visible,
            );
            if !visible || rtype == 0 {
                continue;
            }
            let Some(rc) = render_cache_raw(vm, r, false, false) else {
                continue;
            };
            if rc.w == 0 || rc.h == 0 {
                continue;
            }
            let Some((method, hda)) =
                crate::render::layer_blend::method_for_window(rtype, rop, false)
            else {
                continue;
            };
            crate::render::layer_blend::blt_image(
                &mut out,
                pw as usize,
                ph as usize,
                left,
                top,
                Some((0, 0, pw, ph)),
                &rc.px,
                rc.w,
                rc.h,
                method,
                rop,
                hda,
            );
        }
    }
    if let Ok(mut bs) = vm.native_state_mut::<BitmapState>(bmp) {
        bs.width = pw;
        bs.height = ph;
        bs.pixels = out;
        bs.bpp = 32;
    }
    Ok(())
}

/// `tTVPLayerTreeOwner::NotifyLayerResize` → `BitmapLayerTreeOwner::OnResizeLayer`.
pub fn lto_on_resize(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let (w, h) = primary_size(vm, this);
    if let Some(bmp) = vm
        .native_state::<BitmapLayerTreeOwnerState>(this)
        .ok()
        .and_then(|s| s.bitmap)
    {
        if let Ok(mut bs) = vm.native_state_mut::<BitmapState>(bmp) {
            bs.width = w;
            bs.height = h;
            bs.pixels = vec![0u8; (w.max(0) * h.max(0) * 4) as usize];
            bs.bpp = 32;
        }
    }
    let _ = vm.call_method(
        Value::Object(this),
        "onResizeLayer",
        vec![Value::Integer(w), Value::Integer(h)],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// fire* methods
// ---------------------------------------------------------------------------

fn lto_fire_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_click(vm, this, arg_i64(args, 0), arg_i64(args, 1))?;
    Ok(Value::Void)
}
fn lto_fire_double_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_double_click(vm, this, arg_i64(args, 0), arg_i64(args, 1))?;
    Ok(Value::Void)
}
fn lto_fire_mouse_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_mouse_down(
        vm,
        this,
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    )?;
    Ok(Value::Void)
}
fn lto_fire_mouse_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_mouse_up(
        vm,
        this,
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    )?;
    Ok(Value::Void)
}
fn lto_fire_mouse_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_mouse_move(vm, this, arg_i64(args, 0), arg_i64(args, 1), arg_i64(args, 2))?;
    Ok(Value::Void)
}
fn lto_fire_mouse_wheel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_mouse_wheel(
        vm,
        this,
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    )?;
    Ok(Value::Void)
}
fn lto_fire_release_capture(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    li::release_capture(vm, this)?;
    Ok(Value::Void)
}
fn lto_fire_mouse_out_of_window(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    li::mouse_out_of_window(vm, this)?;
    Ok(Value::Void)
}
fn lto_fire_touch_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_touch_down(
        vm,
        this,
        arg_real(args, 0, 0.0),
        arg_real(args, 1, 0.0),
        arg_real(args, 2, 0.0),
        arg_real(args, 3, 0.0),
        arg_i64(args, 4) as u32,
    )?;
    Ok(Value::Void)
}
fn lto_fire_touch_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_touch_up(
        vm,
        this,
        arg_real(args, 0, 0.0),
        arg_real(args, 1, 0.0),
        arg_real(args, 2, 0.0),
        arg_real(args, 3, 0.0),
        arg_i64(args, 4) as u32,
    )?;
    Ok(Value::Void)
}
fn lto_fire_touch_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_touch_move(
        vm,
        this,
        arg_real(args, 0, 0.0),
        arg_real(args, 1, 0.0),
        arg_real(args, 2, 0.0),
        arg_real(args, 3, 0.0),
        arg_i64(args, 4) as u32,
    )?;
    Ok(Value::Void)
}
fn lto_fire_touch_scaling(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_touch_scaling(
        vm,
        this,
        arg_real(args, 0, 0.0),
        arg_real(args, 1, 0.0),
        arg_real(args, 2, 0.0),
        arg_real(args, 3, 0.0),
        arg_i64(args, 4),
    )?;
    Ok(Value::Void)
}
fn lto_fire_touch_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 6 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_touch_rotate(
        vm,
        this,
        arg_real(args, 0, 0.0),
        arg_real(args, 1, 0.0),
        arg_real(args, 2, 0.0),
        arg_real(args, 3, 0.0),
        arg_real(args, 4, 0.0),
        arg_i64(args, 5),
    )?;
    Ok(Value::Void)
}
fn lto_fire_multi_touch(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    li::fire_multi_touch(vm, this)?;
    Ok(Value::Void)
}
fn lto_fire_key_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_key_down(vm, this, arg_i64(args, 0), arg_i64(args, 1))?;
    Ok(Value::Void)
}
fn lto_fire_key_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    li::fire_key_up(vm, this, arg_i64(args, 0), arg_i64(args, 1))?;
    Ok(Value::Void)
}
fn lto_fire_key_press(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let code = match &args[0] {
        Value::String(s) => s.chars().next().map(|c| c as i64).unwrap_or(0),
        v => tjs2::ops::to_integer(v),
    };
    li::fire_key_press(vm, this, code)?;
    Ok(Value::Void)
}
fn lto_fire_display_rotate(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn lto_fire_recheck_input_state(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    li::force_mouse_recheck(vm, this)?;
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// on* event stubs (scripts may replace these on the instance)
// ---------------------------------------------------------------------------

fn lto_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// properties
// ---------------------------------------------------------------------------

fn lto_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    lto_refresh_bitmap(vm, this)?;
    let bmp = vm.native_state::<BitmapLayerTreeOwnerState>(this)?.bitmap;
    let w = bmp
        .and_then(|b| vm.native_state::<BitmapState>(b).ok().map(|s| s.width))
        .unwrap_or(0);
    Ok(Value::Integer(w))
}
fn lto_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    lto_refresh_bitmap(vm, this)?;
    let bmp = vm.native_state::<BitmapLayerTreeOwnerState>(this)?.bitmap;
    let h = bmp
        .and_then(|b| vm.native_state::<BitmapState>(b).ok().map(|s| s.height))
        .unwrap_or(0);
    Ok(Value::Integer(h))
}
fn lto_get_bitmap(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    lto_refresh_bitmap(vm, this)?;
    match vm.native_state::<BitmapLayerTreeOwnerState>(this)?.bitmap {
        Some(b) => Ok(Value::Object(b)),
        None => Ok(Value::Void),
    }
}
fn lto_get_lto_interface(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn lto_get_focused_layer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let l = vm.native_state::<WindowState>(this)?.focused_layer;
    Ok(match l {
        Some(id) => Value::Object(id),
        None => Value::Null,
    })
}
fn lto_set_focused_layer(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let target = if val.is_void() || val.is_null() {
        None
    } else {
        let id = val
            .as_object()
            .ok_or_else(|| TjsThrow::error("please specify a layer"))?;
        if vm.native_state::<LayerState>(id).is_err() {
            return Err(TjsThrow::error("please specify a layer"));
        }
        Some(id)
    };
    let _ = set_focus_to(vm, this, target, false)?;
    Ok(())
}
fn lto_get_primary_layer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<WindowState>(this)?.primary_layer {
        Some(id) => Ok(Value::Object(id)),
        None => Err(TjsThrow::error("Not have primary layer")),
    }
}

native_class! {
    class BitmapLayerTreeOwnerImpl: BITMAP_LAYER_TREE_OWNER_CLASS {
        name: "BitmapLayerTreeOwner";
        state: BitmapLayerTreeOwnerState;
        construct: lto_construct;
        members: {
            (method "finalize" => lto_noop),
            (method "fireClick" => lto_fire_click),
            (method "fireDoubleClick" => lto_fire_double_click),
            (method "fireMouseDown" => lto_fire_mouse_down),
            (method "fireMouseUp" => lto_fire_mouse_up),
            (method "fireMouseMove" => lto_fire_mouse_move),
            (method "fireMouseWheel" => lto_fire_mouse_wheel),
            (method "fireReleaseCapture" => lto_fire_release_capture),
            (method "fireMouseOutOfWindow" => lto_fire_mouse_out_of_window),
            (method "fireTouchDown" => lto_fire_touch_down),
            (method "fireTouchUp" => lto_fire_touch_up),
            (method "fireTouchMove" => lto_fire_touch_move),
            (method "fireTouchScaling" => lto_fire_touch_scaling),
            (method "fireTouchRotate" => lto_fire_touch_rotate),
            (method "fireMultiTouch" => lto_fire_multi_touch),
            (method "fireKeyDown" => lto_fire_key_down),
            (method "fireKeyUp" => lto_fire_key_up),
            (method "fireKeyPress" => lto_fire_key_press),
            (method "fireDisplayRotate" => lto_fire_display_rotate),
            (method "fireRecheckInputState" => lto_fire_recheck_input_state),
            (method "onSetMouseCursor" => lto_noop),
            (method "onGetCursorPos" => lto_noop),
            (method "onSetCursorPos" => lto_noop),
            (method "onReleaseMouseCapture" => lto_noop),
            (method "onSetHintText" => lto_noop),
            (method "onResizeLayer" => lto_noop),
            (method "onChangeLayerImage" => lto_noop),
            (method "onSetAttentionPoint" => lto_noop),
            (method "onDisableAttentionPoint" => lto_noop),
            (method "onSetImeMode" => lto_noop),
            (method "onResetImeMode" => lto_noop),
            (getter "width" => lto_get_width),
            (getter "height" => lto_get_height),
            (getter "bitmap" => lto_get_bitmap),
            (getter "layerTreeOwnerInterface" => lto_get_lto_interface),
            (getter "focusedLayer" => lto_get_focused_layer),
            (setter "focusedLayer" => lto_set_focused_layer),
            (getter "primaryLayer" => lto_get_primary_layer),
        }
    }
}
