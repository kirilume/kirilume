//! Rust port of the reference `DrawDeviceD2Dm.dll` compatibility plugin
//! (`engine/krkr/src/plugins/DrawDeviceD2D/DrawDeviceD2Dm.cpp`): the
//! `DrawDeviceD2D` window draw device and `Layer.viewState` multi-manager
//! view state used by ZoomView.
//!
//! All device semantics live here: viewState storage on layers, multi-manager
//! ordering, view rect mapping, alpha-preserving main-manager rendering and
//! GPU draw plans. Core only provides generic layer-tree rendering primitives
//! and the [`WindowDrawDeviceOps`] trait hook.

use krkr_core::classes::layer_core::{
    composite_root_layer_rgba, composite_window_default, composite_window_video_overlays,
    render_cache_raw, window_root_layers, LayerState, RawCache,
};
use krkr_core::classes::window::{
    register_window_draw_device_ops, GpuRootView, WindowDrawDeviceOps, WindowState,
};
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use krkr_core::render::layer_blend::{
    blt_image, method_for_window, method_from_layer_types, BltMethod, LT_ALPHA, LT_BINDER, LT_OPAQUE,
};
use krkr_core::render::stretch_blit;
use tjs2::{
    native_class, MemberFlags, NativeGetterFn, NativeMemberDef, NativeMemberKind, NativeState,
    ObjId, ScriptObject, TjsThrow, Value, Vm,
};

struct D2DState {
    width: i64,
    height: i64,
    clear_color: i64,
    layer_manager_index: i64,
    debug_only_manager: i64,
    stretch_type: i64,
    bicubic_param: f64,
    trans_state: f64,
    mask_mode: i64,
    offset_x: i64,
    offset_y: i64,
    zoom_probe_valid: bool,
    last_zoom_num: i64,
    last_zoom_den: i64,
    last_full_screen: bool,
    pending_zoom_refresh: bool,
    refreshing_zoom: bool,
    zoom_refresh_failed: bool,
    window: Option<ObjId>,
}

impl Default for D2DState {
    fn default() -> Self {
        D2DState {
            width: 1920,
            height: 1080,
            clear_color: 0xFF000000u32 as i64,
            layer_manager_index: 0,
            debug_only_manager: -1,
            stretch_type: 0,
            bicubic_param: 0.5,
            trans_state: 0.0,
            mask_mode: 0,
            offset_x: 0,
            offset_y: 0,
            zoom_probe_valid: false,
            last_zoom_num: 1,
            last_zoom_den: 1,
            last_full_screen: false,
            pending_zoom_refresh: false,
            refreshing_zoom: false,
            zoom_refresh_failed: false,
            window: None,
        }
    }
}

impl NativeState for D2DState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(w) = self.window {
            out.push(w);
        }
    }
}

#[derive(Default)]
struct LayerD2DAttachState {
    view_state: Option<ObjId>,
    view_rect: Option<(i64, i64, i64, i64, i64)>,
}

impl NativeState for LayerD2DAttachState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(d) = self.view_state {
            out.push(d);
        }
    }
}

native_class! {
    class LayerD2DAttachClass: LAYER_D2D_ATTACH_CLASS {
        name: "__DrawDeviceD2DLayerAttach";
        state: LayerD2DAttachState;
        members: {}
    }
}

fn arg_i64(args: &[Value], i: usize) -> i64 {
    match args.get(i) {
        Some(Value::Integer(v)) => *v,
        Some(Value::Real(v)) => *v as i64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn mark_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn ensure_layer_attach(vm: &mut Vm, layer: ObjId) -> Result<(), TjsThrow> {
    if vm.native_state::<LayerD2DAttachState>(layer).is_err() {
        vm.attach_native_component(
            layer,
            &LAYER_D2D_ATTACH_CLASS,
            Box::new(LayerD2DAttachState::default()),
        )?;
    }
    Ok(())
}

/// Reference `ProbeZoomViewRefresh` + `TryRefreshZoomView`: when the window
/// zoom/fullscreen changes, ask KAG's ZoomView to recompute its view rect.
fn d2d_try_refresh_zoom_view(vm: &mut Vm, win: ObjId, dev: ObjId) {
    let (full, numer, denom) = match vm.native_state::<WindowState>(win) {
        Ok(ws) => (ws.full_screen, ws.zoom_num, ws.zoom_den),
        Err(_) => return,
    };
    let pending = match vm.native_state_mut::<D2DState>(dev) {
        Ok(mut st) => {
            if !st.zoom_probe_valid
                || st.last_full_screen != full
                || st.last_zoom_num != numer
                || st.last_zoom_den != denom
            {
                st.last_full_screen = full;
                st.last_zoom_num = numer;
                st.last_zoom_den = denom;
                st.zoom_probe_valid = true;
                st.pending_zoom_refresh = true;
            }
            if st.pending_zoom_refresh && !st.refreshing_zoom {
                st.refreshing_zoom = true;
                true
            } else {
                false
            }
        }
        Err(_) => return,
    };
    if !pending {
        return;
    }
    let zoom_view = match vm.get_property(win, "ZoomView") {
        Ok(Value::Object(id))
            if vm.arena.get(id).map(|o| !o.invalidated).unwrap_or(false) =>
        {
            Some(id)
        }
        _ => None,
    };
    let ok = match zoom_view {
        Some(zv) => vm.invoke_member(zv, "resetScreenRect", Vec::new()).is_ok(),
        None => false,
    };
    if let Ok(mut st) = vm.native_state_mut::<D2DState>(dev) {
        st.refreshing_zoom = false;
        if zoom_view.is_some() {
            st.pending_zoom_refresh = false;
            if ok {
                st.zoom_refresh_failed = false;
            } else if !st.zoom_refresh_failed {
                st.zoom_refresh_failed = true;
            }
        }
    }
    if zoom_view.is_some() {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().need_render = true;
        }
    }
}

fn d2d_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<D2DState>(this)?;
    *st = D2DState::default();
    if args.len() >= 2 {
        let w = arg_i64(args, 0);
        let h = arg_i64(args, 1);
        if w > 0 && h > 0 {
            st.width = w;
            st.height = h;
        }
    }
    Ok(Value::Void)
}

fn d2d_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.width))
}
fn d2d_set_width(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.width = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.height))
}
fn d2d_set_height(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.height = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<D2DState>(this)?;
    if args.len() >= 2 {
        let w = arg_i64(args, 0);
        let h = arg_i64(args, 1);
        if w > 0 && h > 0 {
            st.width = w;
            st.height = h;
        }
    }
    Ok(Value::Void)
}
fn d2d_get_clear_color(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D2DState>(this)?.clear_color,
    ))
}
fn d2d_set_clear_color(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.clear_color = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_get_iface(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let _ = vm.native_state::<D2DState>(this)?;
    Ok(Value::Integer(this.index() as i64))
}
fn d2d_get_primary_layers(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let window = vm.native_state::<D2DState>(this)?.window;
    let mut items = Vec::new();
    if let Some(wid) = window {
        for root in window_root_layers(vm, wid) {
            if vm.arena.get(root).map(|o| o.invalidated).unwrap_or(true) {
                continue;
            }
            items.push(Value::Object(root));
        }
    }
    Ok(tjs2::new_array(vm, items))
}
fn d2d_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn d2d_true(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(1))
}
fn d2d_zero(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn d2d_update(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_set_screen_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() >= 4 {
        let w = arg_i64(args, 2);
        let h = arg_i64(args, 3);
        if w > 0 && h > 0 {
            let mut st = vm.native_state_mut::<D2DState>(this)?;
            st.width = w;
            st.height = h;
        }
    }
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_set_primary_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() >= 2 {
        let w = arg_i64(args, 0);
        let h = arg_i64(args, 1);
        if w > 0 && h > 0 {
            let mut st = vm.native_state_mut::<D2DState>(this)?;
            st.width = w;
            st.height = h;
        }
    }
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_set_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<D2DState>(this)?;
    st.offset_x = arg_i64(args, 0);
    st.offset_y = arg_i64(args, 1);
    drop(st);
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_start_transition(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.trans_state = 1.0;
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_stop_transition(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.trans_state = 0.0;
    mark_render(vm);
    Ok(Value::Void)
}
fn d2d_get_lm_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.layer_manager_index))
}
fn d2d_set_lm_index(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.layer_manager_index = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_get_debug_mgr(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.debug_only_manager))
}
fn d2d_set_debug_mgr(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.debug_only_manager = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_get_stretch(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.stretch_type))
}
fn d2d_set_stretch(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.stretch_type = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_get_bicubic(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<D2DState>(this)?.bicubic_param))
}
fn d2d_set_bicubic(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.bicubic_param = tjs2::ops::to_real(&v);
    Ok(())
}
fn d2d_get_trans(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<D2DState>(this)?.trans_state))
}
fn d2d_set_trans(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.trans_state = tjs2::ops::to_real(&v);
    Ok(())
}
fn d2d_get_mask(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D2DState>(this)?.mask_mode))
}
fn d2d_set_mask(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D2DState>(this)?.mask_mode = tjs2::ops::to_integer(&v);
    Ok(())
}
fn d2d_probe_buffer(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let idx = arg_i64(args, 0);
    let x = arg_i64(args, 1);
    let y = arg_i64(args, 2);
    let window = match vm.native_state::<D2DState>(this) {
        Ok(st) => st.window,
        Err(_) => return Ok(Value::Integer(-1)),
    };
    let Some(win) = window else {
        return Ok(Value::Integer(-1));
    };
    let data = collect_views(vm, win, 0, 0);
    let Some(v) = data.views.iter().copied().find(|v| v.index as i64 == idx) else {
        return Ok(Value::Integer(-1));
    };
    if v.pw <= 0 || v.ph <= 0 {
        return Ok(Value::Integer(-3));
    }
    let pw = v.pw as usize;
    let ph = v.ph as usize;
    let tmp = if v.alpha_mode {
        composite_root_alpha_rgba(vm, v.root, pw, ph)
    } else {
        composite_root_layer_rgba(vm, v.root, pw, ph)
    };
    if x < 0 || y < 0 || x >= v.pw || y >= v.ph {
        return Ok(Value::Integer(0));
    }
    let i = ((y as usize) * pw + x as usize) * 4;
    if i + 4 > tmp.len() {
        return Ok(Value::Integer(0));
    }
    let argb = ((tmp[i + 3] as u32) << 24)
        | ((tmp[i] as u32) << 16)
        | ((tmp[i + 1] as u32) << 8)
        | (tmp[i + 2] as u32);
    Ok(Value::Integer(argb as i32 as i64))
}

// ---------------------------------------------------------------------------
// Layer.viewState (plugin-owned per-layer attached state)
// ---------------------------------------------------------------------------

fn dict_int(vm: &Vm, dict: ObjId, name: &str, def: i64) -> i64 {
    match vm.arena.get(dict).and_then(|o| o.props.get(name)) {
        Some(tjs2::PropSlot::Data(Value::Integer(v))) => *v,
        Some(tjs2::PropSlot::Data(Value::Real(v))) => *v as i64,
        Some(tjs2::PropSlot::Data(Value::String(s))) => s.trim().parse().unwrap_or(def),
        _ => def,
    }
}

fn set_rect_fn(vm: &mut Vm, layer: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Ok(Value::Void);
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let x2 = arg_i64(args, 2);
    let y2 = arg_i64(args, 3);
    let ty = if args.len() >= 5 { arg_i64(args, 4) } else { 0 };
    ensure_layer_attach(vm, layer)?;
    vm.native_state_mut::<LayerD2DAttachState>(layer)?.view_rect =
        Some((x, y, x2 - x, y2 - y, ty));
    mark_render(vm);
    Ok(Value::Void)
}

fn layer_get_view_state(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state::<LayerD2DAttachState>(this) {
        if let Some(dict) = st.view_state {
            let alive = vm
                .arena
                .get(dict)
                .map(|o| !o.invalidated)
                .unwrap_or(false);
            if alive {
                return Ok(Value::Object(dict));
            }
        }
    }
    ensure_layer_attach(vm, this)?;
    let dict = tjs2::new_dictionary(vm);
    let Value::Object(did) = dict else {
        return Ok(Value::Void);
    };
    vm.put_prop(did, "visible", Value::Integer(1));
    vm.put_prop(did, "opacity", Value::Integer(255));
    vm.put_prop(did, "zinterp", Value::Integer(0));
    vm.put_prop(did, "order", Value::Integer(0));
    let func = vm.alloc_obj(ScriptObject::native_function(set_rect_fn, Some(this)));
    vm.put_prop(did, "setRect", Value::Object(func));
    vm.native_state_mut::<LayerD2DAttachState>(this)?.view_state = Some(did);
    Ok(Value::Object(did))
}

// ---------------------------------------------------------------------------
// Multi-manager view collection / reference D2D composition semantics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct D2DView {
    root: ObjId,
    index: usize,
    pw: i64,
    ph: i64,
    visible: bool,
    opacity: u32,
    order: i64,
    layer_type: i64,
    view_state: bool,
    has_view: bool,
    rect: (i64, i64, i64, i64),
    target_type: i64,
    alpha_mode: bool,
}

struct D2DViewSet {
    views: Vec<D2DView>,
    screen_w: i64,
    screen_h: i64,
}

fn map_zoomed_view_rect(
    rect: (i64, i64, i64, i64),
    screen_w: i64,
    screen_h: i64,
    numer: i64,
    denom: i64,
) -> (i64, i64, i64, i64) {
    let (x, y, w, h) = rect;
    if numer <= 0 || denom <= 0 || numer >= denom || w <= 0 || h <= 0 {
        return rect;
    }
    let expected_w = screen_w.saturating_mul(numer) / denom;
    let expected_h = screen_h.saturating_mul(numer) / denom;
    if (w - expected_w).abs() > 2 || (h - expected_h).abs() > 2 {
        return rect;
    }
    let x2 = x.saturating_add(w);
    let y2 = y.saturating_add(h);
    let mx = x.saturating_mul(denom) / numer;
    let my = y.saturating_mul(denom) / numer;
    let mx2 = x2.saturating_mul(denom) / numer;
    let my2 = y2.saturating_mul(denom) / numer;
    (mx, my, mx2 - mx, my2 - my)
}

fn collect_views(vm: &Vm, win: ObjId, ow: u32, oh: u32) -> D2DViewSet {
    let roots = window_root_layers(vm, win);
    let (zoom_num, zoom_den) = vm
        .native_state::<WindowState>(win)
        .map(|ws| (ws.zoom_num, ws.zoom_den))
        .unwrap_or((1000, 1000));
    let mut raw = Vec::with_capacity(roots.len());
    let mut screen_w = ow as i64;
    let mut screen_h = oh as i64;
    for (index, root) in roots.into_iter().enumerate() {
        let Ok(st) = vm.native_state::<LayerState>(root) else {
            continue;
        };
        let pw = st.width.max(0);
        let ph = st.height.max(0);
        if index == 0 && pw > 0 && ph > 0 {
            screen_w = pw;
            screen_h = ph;
        }
        let attach = vm.native_state::<LayerD2DAttachState>(root).ok();
        let dict = attach
            .and_then(|a| a.view_state)
            .filter(|d| vm.arena.get(*d).map(|o| !o.invalidated).unwrap_or(false));
        let mut visible = st.visible;
        let mut opacity = st.opacity.clamp(0, 255) as u32;
        let mut order = 0;
        let mut view_state = false;
        let mut has_view = false;
        let mut rect = (0, 0, pw, ph);
        if let Some(dict) = dict {
            view_state = true;
            visible = st.visible && dict_int(vm, dict, "visible", 1) != 0;
            opacity = dict_int(vm, dict, "opacity", 255).clamp(0, 255) as u32;
            order = dict_int(vm, dict, "order", 0);
            if let Some((x, y, w, h, _t)) = attach.and_then(|a| a.view_rect) {
                if w > 0 && h > 0 {
                    has_view = true;
                    rect = (x, y, w, h);
                }
            } else {
                let rx = dict_int(vm, dict, "rectX", 0);
                let ry = dict_int(vm, dict, "rectY", 0);
                let rw = dict_int(vm, dict, "rectW", 0);
                let rh = dict_int(vm, dict, "rectH", 0);
                if rw > 0 && rh > 0 {
                    has_view = true;
                    rect = (rx, ry, rw, rh);
                }
            }
        }
        raw.push(D2DView {
            root,
            index,
            pw,
            ph,
            visible,
            opacity,
            order,
            layer_type: st.layer_type,
            view_state,
            has_view,
            rect,
            target_type: LT_OPAQUE,
            alpha_mode: false,
        });
    }
    let drawn = raw
        .iter()
        .filter(|v| {
            v.visible && v.pw > 0 && v.ph > 0 && !(v.has_view && v.pw <= 32 && v.ph <= 32)
        })
        .count();
    for v in &mut raw {
        if v.has_view {
            v.rect = map_zoomed_view_rect(v.rect, screen_w, screen_h, zoom_num, zoom_den);
        }
        if v.index == 0 {
            v.alpha_mode = drawn > 1;
            v.target_type = if drawn > 1 { LT_ALPHA } else { LT_OPAQUE };
        } else {
            v.target_type = if v.layer_type == LT_ALPHA {
                LT_ALPHA
            } else {
                LT_OPAQUE
            };
        }
    }
    D2DViewSet {
        views: raw,
        screen_w,
        screen_h,
    }
}

// ---------------------------------------------------------------------------
// Plugin-side alpha-preserving layer tree rendering (used for the main
// manager when multiple managers are composed together)
// ---------------------------------------------------------------------------

fn render_node_cache_alpha(vm: &Vm, id: ObjId) -> Option<RawCache> {
    let st = vm.native_state::<LayerState>(id).ok()?;
    let w = st.width.max(0) as usize;
    let h = st.height.max(0) as usize;
    if w == 0 || h == 0 {
        return Some(RawCache {
            w: 0,
            h: 0,
            px: Vec::new(),
        });
    }
    if st
        .transition
        .as_ref()
        .map(|t| t.active)
        .unwrap_or(false)
    {
        return render_cache_raw(vm, id, true, false);
    }
    let mut cache = RawCache {
        w,
        h,
        px: vec![0u8; w * h * 4],
    };
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    if iw > 0 && ih > 0 && st.pixels.len() >= iw * ih * 4 {
        let ox = st.image_left;
        let oy = st.image_top;
        for y in 0..ih {
            let ty = oy + y as i64;
            if ty < 0 || ty >= h as i64 {
                continue;
            }
            for x in 0..iw {
                let tx = ox + x as i64;
                if tx < 0 || tx >= w as i64 {
                    continue;
                }
                let si = (y * iw + x) * 4;
                let di = (ty as usize * w + tx as usize) * 4;
                cache.px[di..di + 4].copy_from_slice(&st.pixels[si..si + 4]);
            }
        }
    }
    composite_children_alpha(vm, id, &mut cache.px, w, h, 0, 0);
    Some(cache)
}

fn composite_children_alpha(
    vm: &Vm,
    parent: ObjId,
    out: &mut [u8],
    w: usize,
    h: usize,
    ox: i64,
    oy: i64,
) {
    let Ok(pst) = vm.native_state::<LayerState>(parent) else {
        return;
    };
    for ci in 0..pst.children.len() {
        let cid = pst.children[ci];
        let Ok(cst) = vm.native_state::<LayerState>(cid) else {
            continue;
        };
        if !cst.visible || cst.opacity <= 0 {
            continue;
        }
        let cleft = ox + cst.left;
        let ctop = oy + cst.top;
        if cst.layer_type == LT_BINDER {
            composite_children_alpha(vm, cid, out, w, h, cleft, ctop);
            continue;
        }
        let ctype = if cst.layer_type == LT_OPAQUE {
            LT_ALPHA
        } else {
            cst.layer_type
        };
        let Some((method, hda)) = method_from_layer_types(ctype, LT_ALPHA) else {
            continue;
        };
        let copacity = cst.opacity.clamp(0, 255) as u32;
        let transition_active = cst
            .transition
            .as_ref()
            .map(|t| t.active)
            .unwrap_or(false);
        let iw = cst.image_width.max(0) as usize;
        let ih = cst.image_height.max(0) as usize;
        let ww = cst.width.max(0) as usize;
        let hh = cst.height.max(0) as usize;
        if cst.children.is_empty()
            && !transition_active
            && ww > 0
            && hh > 0
            && iw > 0
            && ih > 0
            && cst.pixels.len() >= iw * ih * 4
            && cst.image_left == 0
            && cst.image_top == 0
            && iw == ww
            && ih == hh
        {
            blt_image(
                out,
                w,
                h,
                cleft,
                ctop,
                Some((0, 0, w as i64, h as i64)),
                &cst.pixels,
                iw,
                ih,
                method,
                copacity,
                hda,
            );
            continue;
        }
        let Some(cc) = render_node_cache_alpha(vm, cid) else {
            continue;
        };
        if cc.w == 0 || cc.h == 0 {
            continue;
        }
        blt_image(
            out,
            w,
            h,
            cleft,
            ctop,
            Some((0, 0, w as i64, h as i64)),
            &cc.px,
            cc.w,
            cc.h,
            method,
            copacity,
            hda,
        );
    }
}

fn composite_root_alpha_rgba(vm: &Vm, root: ObjId, ow: usize, oh: usize) -> Vec<u8> {
    let mut out = vec![0u8; ow * oh * 4];
    let Ok(rst) = vm.native_state::<LayerState>(root) else {
        return out;
    };
    if !rst.visible || rst.opacity <= 0 {
        return out;
    }
    let left = rst.left;
    let top = rst.top;
    if rst.layer_type == LT_BINDER {
        composite_children_alpha(vm, root, &mut out, ow, oh, left, top);
        return out;
    }
    if let Some(cc) = render_node_cache_alpha(vm, root) {
        if cc.w > 0 && cc.h > 0 {
            blt_image(
                &mut out,
                ow,
                oh,
                left,
                top,
                Some((0, 0, ow as i64, oh as i64)),
                &cc.px,
                cc.w,
                cc.h,
                BltMethod::Copy,
                255,
                false,
            );
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Window draw device hooks
// ---------------------------------------------------------------------------

fn d2d_ops_matches(vm: &Vm, dev: ObjId) -> bool {
    vm.native_state::<D2DState>(dev).is_ok()
}

fn d2d_attach_window(vm: &mut Vm, dev: ObjId, win: ObjId, attach: bool) {
    if let Ok(mut st) = vm.native_state_mut::<D2DState>(dev) {
        if attach {
            st.window = Some(win);
        } else if st.window == Some(win) {
            st.window = None;
        }
    }
}

fn d2d_compose(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    out: &mut Vec<u8>,
    ow: usize,
    oh: usize,
) {
    d2d_try_refresh_zoom_view(vm, win, dev);
    let (clear_color, offset_x, offset_y, debug_mgr) = match vm.native_state::<D2DState>(dev) {
        Ok(st) => (
            st.clear_color as u32,
            st.offset_x,
            st.offset_y,
            st.debug_only_manager,
        ),
        Err(_) => {
            composite_window_default(vm, win, out, ow, oh);
            return;
        }
    };
    let data = collect_views(vm, win, ow as u32, oh as u32);
    let any_view_state = data.views.iter().any(|v| v.view_state);
    if !any_view_state
        && data.views.len() <= 1
        && offset_x == 0
        && offset_y == 0
        && debug_mgr < 0
        && clear_color == 0xFF000000
    {
        composite_window_default(vm, win, out, ow, oh);
        return;
    }
    let screen_w = data.screen_w;
    let screen_h = data.screen_h;
    out.clear();
    out.resize(ow * oh * 4, 0);
    let clear = [
        ((clear_color >> 16) & 0xff) as u8,
        ((clear_color >> 8) & 0xff) as u8,
        (clear_color & 0xff) as u8,
        ((clear_color >> 24) & 0xff) as u8,
    ];
    for px in out.chunks_exact_mut(4) {
        px.copy_from_slice(&clear);
    }
    let mut views = data.views;
    views.sort_by_key(|v| (v.order, v.index));
    for v in views {
        if !v.visible || v.pw <= 0 || v.ph <= 0 {
            continue;
        }
        if v.has_view && v.pw <= 32 && v.ph <= 32 {
            continue;
        }
        if debug_mgr >= 0 && v.index as i64 != debug_mgr {
            continue;
        }
        let pw = v.pw as usize;
        let ph = v.ph as usize;
        let tmp = if v.alpha_mode {
            composite_root_alpha_rgba(vm, v.root, pw, ph)
        } else {
            composite_root_layer_rgba(vm, v.root, pw, ph)
        };
        let (method, hda) = if v.alpha_mode && !v.view_state {
            (BltMethod::AlphaOnAlpha, false)
        } else {
            method_for_window(v.layer_type, v.opacity, false)
                .unwrap_or((BltMethod::AlphaOnAlpha, false))
        };
        let (dx, dy, dw, dh) = if v.has_view {
            (
                v.rect.0 + offset_x,
                v.rect.1 + offset_y,
                v.rect.2,
                v.rect.3,
            )
        } else {
            (0, 0, screen_w, screen_h)
        };
        if dw <= 0 || dh <= 0 {
            continue;
        }
        stretch_blit(
            out,
            ow,
            oh,
            (dx, dy, dw, dh),
            Some((0, 0, ow as i64, oh as i64)),
            &tmp,
            pw,
            ph,
            (0, 0, pw as i64, ph as i64),
            method,
            v.opacity,
            0,
            hda,
        );
    }
    composite_window_video_overlays(vm, win, out, ow, oh);
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
}

fn d2d_input_root(vm: &Vm, win: ObjId, _dev: ObjId) -> Option<ObjId> {
    vm.native_state::<WindowState>(win)
        .ok()
        .and_then(|ws| ws.primary_layer)
}

fn d2d_gpu_views(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    ow: u32,
    oh: u32,
) -> Option<Vec<GpuRootView>> {
    d2d_try_refresh_zoom_view(vm, win, dev);
    let st = vm.native_state::<D2DState>(dev).ok()?;
    let (offset_x, offset_y, debug_mgr) = (st.offset_x, st.offset_y, st.debug_only_manager);
    let data = collect_views(vm, win, ow, oh);
    let mut views = data.views;
    views.sort_by_key(|v| (v.order, v.index));
    let mut out = Vec::new();
    for v in views {
        if !v.visible || v.pw <= 0 || v.ph <= 0 {
            continue;
        }
        if v.has_view && v.pw <= 32 && v.ph <= 32 {
            continue;
        }
        if debug_mgr >= 0 && v.index as i64 != debug_mgr {
            continue;
        }
        let (dest_x, dest_y, dest_w, dest_h) = if v.has_view {
            (
                v.rect.0 + offset_x,
                v.rect.1 + offset_y,
                v.rect.2,
                v.rect.3,
            )
        } else {
            (0, 0, data.screen_w, data.screen_h)
        };
        if dest_w <= 0 || dest_h <= 0 {
            continue;
        }
        out.push(GpuRootView {
            root: v.root,
            dest_x,
            dest_y,
            dest_w,
            dest_h,
            opacity: v.opacity,
            target_type: v.target_type,
        });
    }
    Some(out)
}

struct D2DBackend;

static D2D_BACKEND: D2DBackend = D2DBackend;

impl WindowDrawDeviceOps for D2DBackend {
    fn matches(&self, vm: &Vm, dev: ObjId) -> bool {
        d2d_ops_matches(vm, dev)
    }
    fn attach_window(&self, vm: &mut Vm, dev: ObjId, win: ObjId, attach: bool) {
        d2d_attach_window(vm, dev, win, attach);
    }
    fn compose(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        out: &mut Vec<u8>,
        ow: usize,
        oh: usize,
    ) {
        d2d_compose(vm, win, dev, out, ow, oh);
    }
    fn input_root(&self, vm: &Vm, win: ObjId, dev: ObjId) -> Option<ObjId> {
        d2d_input_root(vm, win, dev)
    }
    fn gpu_views(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        ow: u32,
        oh: u32,
    ) -> Option<Vec<GpuRootView>> {
        d2d_gpu_views(vm, win, dev, ow, oh)
    }
    fn gpu_clear_color(&self, vm: &Vm, _win: ObjId, dev: ObjId) -> u32 {
        vm.native_state::<D2DState>(dev)
            .map(|st| st.clear_color as u32)
            .unwrap_or(0xFF000000)
    }
}

native_class! {
    class DrawDeviceD2D: DRAW_DEVICE_D2D_CLASS {
        name: "DrawDeviceD2D";
        state: D2DState;
        construct: d2d_construct;
        members: {
            (getter "width" => d2d_get_width),
            (setter "width" => d2d_set_width),
            (getter "height" => d2d_get_height),
            (setter "height" => d2d_set_height),
            (getter "interface" => d2d_get_iface),
            (getter "clearColor" => d2d_get_clear_color),
            (setter "clearColor" => d2d_set_clear_color),
            (getter "layerManagerIndex" => d2d_get_lm_index),
            (setter "layerManagerIndex" => d2d_set_lm_index),
            (getter "debugOnlyManager" => d2d_get_debug_mgr),
            (setter "debugOnlyManager" => d2d_set_debug_mgr),
            (getter "stretchType" => d2d_get_stretch),
            (setter "stretchType" => d2d_set_stretch),
            (getter "bicubicParam" => d2d_get_bicubic),
            (setter "bicubicParam" => d2d_set_bicubic),
            (getter "transState" => d2d_get_trans),
            (setter "transState" => d2d_set_trans),
            (getter "maskMode" => d2d_get_mask),
            (setter "maskMode" => d2d_set_mask),
            (getter "primaryLayers" => d2d_get_primary_layers),
            (method "setSize" => d2d_set_size),
            (method "checkEnable" => d2d_true),
            (method "getModule" => d2d_zero),
            (method "update" => d2d_update),
            (method "capture" => d2d_noop),
            (method "startTransition" => d2d_start_transition),
            (method "stopTransition" => d2d_stop_transition),
            (method "setScreenRect" => d2d_set_screen_rect),
            (method "setPrimarySize" => d2d_set_primary_size),
            (method "setOffset" => d2d_set_offset),
            (method "probeBuffer" => d2d_probe_buffer),
            (method "recreate" => d2d_noop),
            (method "finalize" => d2d_noop),
            (method "dump" => d2d_noop),
        }
    }
}

const fn lprop_get(name: &'static str, get: tjs2::NativeGetterFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Property { get: Some(get), set: None },
    }
}

static LAYER_VIEW_MEMBERS: &[NativeMemberDef] = &[lprop_get("viewState", layer_get_view_state)];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    register_window_draw_device_ops(&D2D_BACKEND);
    ctx.register_native_class(&DRAW_DEVICE_D2D_CLASS)?;
    ctx.attach_native_members("Layer", LAYER_VIEW_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "DrawDeviceD2D.dll",
    register,
    unregister: None,
};

pub static PLUGIN_M: PluginDef = PluginDef {
    name: "DrawDeviceD2Dm.dll",
    register,
    unregister: None,
};
