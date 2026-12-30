//! Rust port of the original internal `drawdeviceD3D.dll` plugin
//! (`plugins/DrawDeviceD3D/*`): the script-facing `DrawDeviceD3D`/`D3D`
//! devices, `D3DLayer`/`D3DImage`/`D3DPicture` GPU-layer emulation and
//! `D3DEmotePlayer`.
//!
//! Rendering has two paths sharing the same script semantics:
//! * `gpu` (default): wgpu pipelines for D3D layer pictures, LayerManager
//!   pages and E-mote meshes, mirroring the reference `iTVPRenderBackend`
//!   GPU path;
//! * CPU software compositor in this file, kept as fallback
//!   (`KRKR_RS_RENDER=software` or when wgpu is unavailable).

use krkr_core::classes::layer_core::{
    composite_root_layer_rgba, composite_window_video_overlays, window_root_layers, LayerState,
};
use krkr_core::classes::window::{
    register_window_draw_device_ops, WindowDrawDeviceOps,
};
use krkr_core::main::host::{arg_f64, arg_i64, arg_str, host_handle};
use krkr_core::render::mesh::{self, MeshParams, MeshTarget, MeshTexture, MeshVertex};
use emote::math::{emote_translate, Matrix4};
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    native_class, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm,
};

mod gpu;

const DRAW_PLANE_BOTH: i64 = 0;
const DRAW_PLANE_FRONT: i64 = 1;
const DRAW_PLANE_BACK: i64 = 2;

// ---------------------------------------------------------------------------
// States
// ---------------------------------------------------------------------------

struct D3DDeviceState {
    width: i64,
    height: i64,
    screen_x: i64,
    screen_y: i64,
    screen_w: i64,
    screen_h: i64,
    offset_x: i64,
    offset_y: i64,
    layer_manager_index: i64,
    clear_color: u32,
    stretch_type: i64,
    bicubic_param: f64,
    trans_state: f64,
    mask_mode: i64,
    window: Option<ObjId>,
    windows: Vec<ObjId>,
    layers: Vec<ObjId>,
    prev_frame: Option<Vec<u8>>,
    transition_active: bool,
    transition_progress: f64,
    layer_draw_index: i64,
    gpu: Option<std::rc::Rc<std::cell::RefCell<gpu::GpuDeviceState>>>,
}

impl Default for D3DDeviceState {
    fn default() -> Self {
        D3DDeviceState {
            width: 0,
            height: 0,
            screen_x: 0,
            screen_y: 0,
            screen_w: 0,
            screen_h: 0,
            offset_x: 0,
            offset_y: 0,
            layer_manager_index: 0,
            clear_color: 0xFF00_0000,
            stretch_type: 0,
            bicubic_param: 0.5,
            trans_state: 1.0,
            mask_mode: 0,
            window: None,
            windows: Vec::new(),
            layers: Vec::new(),
            prev_frame: None,
            transition_active: false,
            transition_progress: 1.0,
            layer_draw_index: 1,
            gpu: None,
        }
    }
}

impl tjs2::NativeState for D3DDeviceState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        out.extend(self.windows.iter().copied());
        out.extend(self.window);
        out.extend(self.layers.iter().copied());
    }
}

#[derive(Clone)]
struct D3DLayerState {
    device: Option<ObjId>,
    script_object: Option<ObjId>,
    draw_plane: i64,
    front_index: i64,
    back_index: i64,
    matrix: [f32; 16],
    updated: bool,
    pictures: Vec<ObjId>,
    emote_players: Vec<ObjId>,
}

impl Default for D3DLayerState {
    fn default() -> Self {
        let mut matrix = [0.0f32; 16];
        matrix[0] = 1.0;
        matrix[5] = 1.0;
        matrix[10] = 1.0;
        matrix[15] = 1.0;
        D3DLayerState {
            device: None,
            script_object: None,
            draw_plane: DRAW_PLANE_BOTH,
            front_index: 0,
            back_index: 0,
            matrix,
            updated: false,
            pictures: Vec::new(),
            emote_players: Vec::new(),
        }
    }
}

impl tjs2::NativeState for D3DLayerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        out.extend(self.device);
        out.extend(self.script_object);
        out.extend(self.pictures.iter().copied());
        out.extend(self.emote_players.iter().copied());
    }
}

#[derive(Default)]
struct D3DImageState {
    device: Option<ObjId>,
    width: i64,
    height: i64,
    pixels: Vec<u8>,
    version: u64,
}

impl tjs2::NativeState for D3DImageState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        out.extend(self.device);
    }
}

struct D3DPictureState {
    layer: Option<ObjId>,
    image: Option<ObjId>,
    src_x: i64,
    src_y: i64,
    src_w: i64,
    src_h: i64,
    dst_x: i64,
    dst_y: i64,
    blend_mode: i64,
    opacity: i64,
    coord_x: f64,
    coord_y: f64,
}

impl Default for D3DPictureState {
    fn default() -> Self {
        D3DPictureState {
            layer: None,
            image: None,
            src_x: 0,
            src_y: 0,
            src_w: 0,
            src_h: 0,
            dst_x: 0,
            dst_y: 0,
            blend_mode: 2,
            opacity: 255,
            coord_x: 0.0,
            coord_y: 0.0,
        }
    }
}

impl tjs2::NativeState for D3DPictureState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        out.extend(self.layer);
        out.extend(self.image);
    }
}

#[derive(Default)]
struct LayerD3DAttachState {
    draw_plane: i64,
    front_index: i64,
    back_index: i64,
}

impl tjs2::NativeState for LayerD3DAttachState {}

native_class! {
    class LayerD3DAttachClass: LAYER_D3D_ATTACH_CLASS {
        name: "__DrawDeviceD3DLayerAttach";
        state: LayerD3DAttachState;
        members: {}
    }
}

// ---------------------------------------------------------------------------
// DrawDeviceD3D / D3D
// ---------------------------------------------------------------------------

fn d3d_device_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0);
    let h = arg_i64(args, 1);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.width = w;
    st.height = h;
    st.screen_w = w;
    st.screen_h = h;
    Ok(Value::Void)
}

fn d3d_device_finalize(_vm: &mut Vm, _this: ObjId) {}

fn d3d_get_interface(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let _ = vm.native_state::<D3DDeviceState>(this)?;
    Ok(Value::Integer(this.index() as i64))
}
fn d3d_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D3DDeviceState>(this)?.width))
}
fn d3d_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.width = tjs2::ops::to_integer(&val);
    Ok(())
}
fn d3d_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D3DDeviceState>(this)?.height))
}
fn d3d_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.height = tjs2::ops::to_integer(&val);
    Ok(())
}
fn d3d_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0);
    let h = arg_i64(args, 1);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.width = w;
    st.height = h;
    Ok(Value::Void)
}
fn d3d_get_clear_color(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DDeviceState>(this)?.clear_color as i64,
    ))
}
fn d3d_set_clear_color(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.clear_color =
        tjs2::ops::to_integer(&val) as u32;
    Ok(())
}
fn d3d_get_layer_manager_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DDeviceState>(this)?.layer_manager_index,
    ))
}
fn d3d_set_layer_manager_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let i = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    if i >= 0 {
        st.layer_manager_index = i;
    }
    Ok(())
}
fn d3d_get_stretch_type(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DDeviceState>(this)?.stretch_type,
    ))
}
fn d3d_set_stretch_type(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.stretch_type = tjs2::ops::to_integer(&val);
    Ok(())
}
fn d3d_get_bicubic_param(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DDeviceState>(this)?.bicubic_param,
    ))
}
fn d3d_set_bicubic_param(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.bicubic_param = tjs2::ops::to_real(&val);
    Ok(())
}
fn d3d_get_trans_state(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DDeviceState>(this)?.trans_state,
    ))
}
fn d3d_set_trans_state(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_real(&val);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.trans_state = v;
    if st.transition_active {
        st.transition_progress = (1.0 - v).clamp(0.0, 1.0);
    }
    Ok(())
}
fn d3d_get_mask_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DDeviceState>(this)?.mask_mode,
    ))
}
fn d3d_set_mask_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DDeviceState>(this)?.mask_mode = tjs2::ops::to_integer(&val);
    Ok(())
}

fn d3d_get_primary_layers(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let windows = vm.native_state::<D3DDeviceState>(this)?.windows.clone();
    let mut items = Vec::new();
    for wid in windows {
        for root in window_root_layers(vm, wid) {
            if vm.arena.get(root).map(|o| o.invalidated).unwrap_or(true) {
                continue;
            }
            items.push(Value::Object(root));
        }
    }
    Ok(tjs2::new_array(vm, items))
}

fn d3d_get_children(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let layers = vm.native_state::<D3DDeviceState>(this)?.layers.clone();
    let mut items = Vec::new();
    for lid in layers {
        if vm.arena.get(lid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        if let Ok(lst) = vm.native_state::<D3DLayerState>(lid) {
            if let Some(so) = lst.script_object {
                items.push(Value::Object(so));
            }
        }
    }
    Ok(tjs2::new_array(vm, items))
}

fn d3d_check_enable(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(arg_str(args, 0) == "emote"))
}

fn d3d_get_module(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    if name == "emote" {
        let mask_mode = vm.native_state::<D3DDeviceState>(this)?.mask_mode;
        let dict = tjs2::new_dictionary(vm);
        if let Value::Object(id) = dict {
            vm.put_prop(id, "maskMode", Value::Integer(mask_mode));
        }
        return Ok(dict);
    }
    Ok(Value::Void)
}

fn d3d_update(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let _diff = arg_f64(args, 0);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    if st.transition_active {
        st.transition_progress = (1.0 - st.trans_state).clamp(0.0, 1.0);
    }
    Ok(Value::Void)
}

fn d3d_after_update(vm: &mut Vm, this: ObjId, diff: Option<f64>) -> Result<(), TjsThrow> {
    drive_layers_on_update(vm, this, diff)?;
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(())
}

fn d3d_device_update(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let diff = arg_f64(args, 0);
    d3d_update(vm, this, args)?;
    d3d_after_update(vm, this, Some(diff))?;
    Ok(Value::Void)
}

fn d3d_device_capture(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(layer_obj) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    if vm.native_state::<LayerState>(layer_obj).is_err() {
        return Ok(Value::Void);
    }
    let index = arg_i64(args, 1);
    let (dev_w, dev_h) = {
        let st = vm.native_state::<D3DDeviceState>(this)?;
        (st.width.max(0) as usize, st.height.max(0) as usize)
    };
    if dev_w == 0 || dev_h == 0 {
        return Ok(Value::Void);
    }
    if index >= 5_000_000 {
        let win = vm.native_state::<D3DDeviceState>(this)?.window;
        let mut frame = vec![0u8; dev_w * dev_h * 4];
        let mut have_gpu = false;
        if let Some(win) = win {
            if let Some((gw, gh, px)) =
                gpu::d3d_gpu_capture_pixels(vm, win, this, index >= 99_999_999)
            {
                if gw as usize == dev_w && gh as usize == dev_h && px.len() == frame.len() {
                    frame = px;
                    have_gpu = true;
                }
            }
            if !have_gpu {
                let _ = compose_frame(
                    vm,
                    win,
                    this,
                    &mut frame,
                    dev_w,
                    dev_h,
                    false,
                    index >= 99_999_999,
                );
            }
        }
        assign_capture_to_layer(vm, layer_obj, dev_w, dev_h, &frame)?;
    } else if let Some(win) = vm.native_state::<D3DDeviceState>(this)?.window {
        let roots = window_root_layers(vm, win);
        if index >= 0 && (index as usize) < roots.len() {
            let buf = composite_root_layer_rgba(vm, roots[index as usize], dev_w, dev_h);
            assign_capture_to_layer(vm, layer_obj, dev_w, dev_h, &buf)?;
        }
    }
    Ok(Value::Void)
}

fn assign_capture_to_layer(
    vm: &mut Vm,
    layer_id: ObjId,
    w: usize,
    h: usize,
    px: &[u8],
) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(layer_id)?;
    st.width = w as i64;
    st.height = h as i64;
    st.resize_image(w as i64, h as i64);
    if st.pixels.len() == px.len() {
        st.pixels.copy_from_slice(px);
    }
    st.touch_image();
    Ok(())
}

fn d3d_device_start_transition(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    let (w, h, win) = {
        let st = vm.native_state::<D3DDeviceState>(this)?;
        (st.width.max(0) as usize, st.height.max(0) as usize, st.window)
    };
    if w == 0 || h == 0 {
        return Ok(Value::Void);
    }
    if gpu::gpu_enabled() {
        if let Some(win) = win {
            if gpu::d3d_gpu_snapshot_prev(vm, win, this) {
                let st = vm.native_state_mut::<D3DDeviceState>(this)?;
                st.prev_frame = None;
                st.transition_active = true;
                st.transition_progress = 0.0;
                st.trans_state = 1.0;
                return Ok(Value::Void);
            }
        }
    }
    let mut prev = vec![0u8; w * h * 4];
    if let Some(win) = win {
        let _ = compose_frame(vm, win, this, &mut prev, w, h, false, true);
    }
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.prev_frame = Some(prev);
    st.transition_active = true;
    st.transition_progress = 0.0;
    st.trans_state = 1.0;
    Ok(Value::Void)
}

fn d3d_device_stop_transition(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    if st.transition_active {
        st.transition_active = false;
        st.transition_progress = 1.0;
        st.trans_state = 1.0;
        st.prev_frame = None;
        st.layer_draw_index = if st.layer_draw_index == 1 { 2 } else { 1 };
    } else {
        st.transition_active = false;
        st.transition_progress = 1.0;
        st.trans_state = 1.0;
        st.prev_frame = None;
    }
    Ok(Value::Void)
}

fn d3d_device_set_screen_rect(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let w = arg_i64(args, 2);
    let h = arg_i64(args, 3);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.screen_x = x;
    st.screen_y = y;
    st.screen_w = w;
    st.screen_h = h;
    Ok(Value::Void)
}

fn d3d_device_set_primary_size(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0);
    let h = arg_i64(args, 1);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.width = w;
    st.height = h;
    st.prev_frame = None;
    st.transition_active = false;
    st.transition_progress = 1.0;
    st.trans_state = 1.0;
    Ok(Value::Void)
}

fn d3d_device_set_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state_mut::<D3DDeviceState>(this)?;
    st.offset_x = x;
    st.offset_y = y;
    Ok(Value::Void)
}

fn d3d_device_recreate(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn d3d_device_finalize_method(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class D3DDeviceD3DClass: D3D_DEVICE_D3D_CLASS {
        name: "DrawDeviceD3D";
        state: D3DDeviceState;
        construct: d3d_device_construct;
        finalize: d3d_device_finalize;
        members: {
            (getter "interface" => d3d_get_interface),
            (getter "width" => d3d_get_width),
            (setter "width" => d3d_set_width),
            (getter "height" => d3d_get_height),
            (setter "height" => d3d_set_height),
            (method "setSize" => d3d_set_size),
            (getter "clearColor" => d3d_get_clear_color),
            (setter "clearColor" => d3d_set_clear_color),
            (getter "layerManagerIndex" => d3d_get_layer_manager_index),
            (setter "layerManagerIndex" => d3d_set_layer_manager_index),
            (getter "stretchType" => d3d_get_stretch_type),
            (setter "stretchType" => d3d_set_stretch_type),
            (getter "bicubicParam" => d3d_get_bicubic_param),
            (setter "bicubicParam" => d3d_set_bicubic_param),
            (getter "transState" => d3d_get_trans_state),
            (setter "transState" => d3d_set_trans_state),
            (getter "maskMode" => d3d_get_mask_mode),
            (setter "maskMode" => d3d_set_mask_mode),
            (getter "primaryLayers" => d3d_get_primary_layers),
            (getter "children" => d3d_get_children),
            (method "checkEnable" => d3d_check_enable),
            (method "getModule" => d3d_get_module),
            (method "update" => d3d_device_update),
            (method "capture" => d3d_device_capture),
            (method "startTransition" => d3d_device_start_transition),
            (method "stopTransition" => d3d_device_stop_transition),
            (method "setScreenRect" => d3d_device_set_screen_rect),
            (method "setPrimarySize" => d3d_device_set_primary_size),
            (method "setOffset" => d3d_device_set_offset),
            (method "recreate" => d3d_device_recreate),
            (method "finalize" => d3d_device_finalize_method),
        }
    }
}

native_class! {
    class D3DClass: D3D_CLASS {
        name: "D3D";
        state: D3DDeviceState;
        construct: d3d_device_construct;
        finalize: d3d_device_finalize;
        members: {
            (getter "interface" => d3d_get_interface),
            (getter "width" => d3d_get_width),
            (setter "width" => d3d_set_width),
            (getter "height" => d3d_get_height),
            (setter "height" => d3d_set_height),
            (method "setSize" => d3d_set_size),
            (getter "clearColor" => d3d_get_clear_color),
            (setter "clearColor" => d3d_set_clear_color),
            (getter "layerManagerIndex" => d3d_get_layer_manager_index),
            (setter "layerManagerIndex" => d3d_set_layer_manager_index),
            (getter "stretchType" => d3d_get_stretch_type),
            (setter "stretchType" => d3d_set_stretch_type),
            (getter "bicubicParam" => d3d_get_bicubic_param),
            (setter "bicubicParam" => d3d_set_bicubic_param),
            (getter "transState" => d3d_get_trans_state),
            (setter "transState" => d3d_set_trans_state),
            (getter "maskMode" => d3d_get_mask_mode),
            (setter "maskMode" => d3d_set_mask_mode),
            (getter "primaryLayers" => d3d_get_primary_layers),
            (getter "children" => d3d_get_children),
            (method "checkEnable" => d3d_check_enable),
            (method "getModule" => d3d_get_module),
            (method "update" => d3d_device_update),
            (method "capture" => d3d_device_capture),
            (method "startTransition" => d3d_device_start_transition),
            (method "stopTransition" => d3d_device_stop_transition),
            (method "setScreenRect" => d3d_device_set_screen_rect),
            (method "setPrimarySize" => d3d_device_set_primary_size),
            (method "setOffset" => d3d_device_set_offset),
            (method "recreate" => d3d_device_recreate),
            (method "finalize" => d3d_device_finalize_method),
        }
    }
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

fn d3d_ops_matches(vm: &Vm, id: ObjId) -> bool {
    vm.native_state::<D3DDeviceState>(id).is_ok()
}

fn d3d_attach_window(vm: &mut Vm, dev: ObjId, win: ObjId, attach: bool) {
    if let Ok(st) = vm.native_state_mut::<D3DDeviceState>(dev) {
        if attach {
            if !st.windows.contains(&win) {
                st.windows.push(win);
            }
            st.window = Some(win);
        } else {
            st.windows.retain(|w| *w != win);
            if st.window == Some(win) {
                st.window = st.windows.last().copied();
            }
        }
    }
}

fn drive_layers_on_update(vm: &mut Vm, dev: ObjId, diff: Option<f64>) -> Result<(), TjsThrow> {
    let layer_ids = match vm.native_state::<D3DDeviceState>(dev) {
        Ok(st) => st.layers.clone(),
        Err(_) => return Ok(()),
    };
    for lid in layer_ids {
        if vm.arena.get(lid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let (script, updated) = match vm.native_state::<D3DLayerState>(lid) {
            Ok(st) => (st.script_object, st.updated),
            Err(_) => continue,
        };
        let d = match diff {
            Some(d) => d,
            None => {
                if updated {
                    continue;
                }
                0.0
            }
        };
        if let Some(so) = script {
            let _ = vm.call_method(Value::Object(so), "onUpdate", vec![Value::Real(d)]);
        }
        if let Ok(st) = vm.native_state_mut::<D3DLayerState>(lid) {
            st.updated = true;
        }
    }
    Ok(())
}

fn fill_argb(target: &mut [u8], argb: u32) {
    let r = ((argb >> 16) & 0xff) as u8;
    let g = ((argb >> 8) & 0xff) as u8;
    let b = (argb & 0xff) as u8;
    let a = ((argb >> 24) & 0xff) as u8;
    for px in target.chunks_exact_mut(4) {
        px[0] = r;
        px[1] = g;
        px[2] = b;
        px[3] = a;
    }
}

struct DrawLayer {
    id: ObjId,
    plane: i64,
    front_index: i64,
}

fn collect_draw_layers(vm: &Vm, dev: ObjId) -> (Vec<DrawLayer>, Vec<DrawLayer>) {
    let mut front = Vec::new();
    let mut back = Vec::new();
    let Ok(st) = vm.native_state::<D3DDeviceState>(dev) else {
        return (front, back);
    };
    for &lid in &st.layers {
        if vm.arena.get(lid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        if let Ok(lst) = vm.native_state::<D3DLayerState>(lid) {
            let entry = DrawLayer {
                id: lid,
                plane: lst.draw_plane,
                front_index: lst.front_index,
            };
            if entry.plane == DRAW_PLANE_BACK {
                back.push(entry);
            } else {
                front.push(entry);
            }
        }
    }
    front.sort_by_key(|l| l.front_index);
    back.sort_by_key(|l| l.front_index);
    (front, back)
}

#[allow(clippy::too_many_arguments)]
fn d3d_picture_quad(
    m: &[f32; 16],
    pic: &D3DPictureState,
    offset_x: i64,
    offset_y: i64,
    sw: f32,
    sh: f32,
    tw: f32,
    th: f32,
) -> [MeshVertex; 4] {
    let px = (pic.dst_x + offset_x) as f32 + pic.coord_x as f32;
    let py = (pic.dst_y + offset_y) as f32 + pic.coord_y as f32;
    let pw = pic.src_w as f32;
    let ph = pic.src_h as f32;
    let u0 = pic.src_x as f32 / sw;
    let v0 = pic.src_y as f32 / sh;
    let u1 = (pic.src_x + pic.src_w) as f32 / sw;
    let v1 = (pic.src_y + pic.src_h) as f32 / sh;
    let l = px;
    let t = py;
    let r = px + pw;
    let b = py + ph;
    let tf = |x: f32, y: f32| -> (f32, f32) {
        let cx = m[0] * x + m[4] * y + m[12];
        let cy = m[1] * x + m[5] * y + m[13];
        (cx / tw * 2.0, cy / th * 2.0)
    };
    let (x0, y0) = tf(l, t);
    let (x1, y1) = tf(r, t);
    let (x2, y2) = tf(r, b);
    let (x3, y3) = tf(l, b);
    [
        MeshVertex { x: x0, y: y0, u: u0, v: v0 },
        MeshVertex { x: x1, y: y1, u: u1, v: v0 },
        MeshVertex { x: x2, y: y2, u: u1, v: v1 },
        MeshVertex { x: x3, y: y3, u: u0, v: v1 },
    ]
}

fn draw_d3d_layer(
    vm: &mut Vm,
    dev: ObjId,
    lid: ObjId,
    out: &mut [u8],
    ow: usize,
    oh: usize,
) {
    let (matrix, pictures, emote_players, offset_x, offset_y, dev_w, dev_h) = {
        let Ok(lst) = vm.native_state::<D3DLayerState>(lid) else {
            return;
        };
        let Ok(dst) = vm.native_state::<D3DDeviceState>(dev) else {
            return;
        };
        (
            lst.matrix,
            lst.pictures.clone(),
            lst.emote_players.clone(),
            dst.offset_x,
            dst.offset_y,
            dst.width,
            dst.height,
        )
    };
    for pid in pictures {
        if vm.arena.get(pid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let pic = match vm.native_state::<D3DPictureState>(pid) {
            Ok(p) => D3DPictureState {
                layer: p.layer,
                image: p.image,
                src_x: p.src_x,
                src_y: p.src_y,
                src_w: p.src_w,
                src_h: p.src_h,
                dst_x: p.dst_x,
                dst_y: p.dst_y,
                blend_mode: p.blend_mode,
                opacity: p.opacity,
                coord_x: p.coord_x,
                coord_y: p.coord_y,
            },
            Err(_) => continue,
        };
        let Some(img_id) = pic.image else { continue };
        if vm.arena.get(img_id).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let Ok(img) = vm.native_state::<D3DImageState>(img_id) else {
            continue;
        };
        if img.width <= 0 || img.height <= 0 || img.pixels.is_empty() {
            continue;
        }
        let sw = img.width as f32;
        let sh = img.height as f32;
        let opacity = pic.opacity as f32 / 255.0;
        if opacity <= 0.0 || pic.src_w <= 0 || pic.src_h <= 0 {
            continue;
        }
        let tw = if dev_w > 0 { dev_w as f32 } else { ow as f32 };
        let th = if dev_h > 0 { dev_h as f32 } else { oh as f32 };
        let base_rect = d3d_picture_quad(&matrix, &pic, offset_x, offset_y, sw, sh, tw, th);
        let blend_mode = match pic.blend_mode {
            3 | 12 => 3,
            5 => 1,
            _ => 0,
        };
        let tex = MeshTexture {
            pixels: &img.pixels,
            width: img.width as i32,
            height: img.height as i32,
        };
        let params = MeshParams {
            width: ow as i32,
            height: oh as i32,
            opacity,
            color_modulation: [1.0; 4],
            blend_mode,
            uniform_color: None,
            mask: None,
        };
        let mut target = MeshTarget::Rgba(out);
        mesh::draw_mesh(
            &mut target,
            &tex,
            &base_rect,
            &[0u16, 1, 2, 2, 3, 0],
            &params,
        );
    }
    for eid in emote_players {
        if vm.arena.get(eid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        draw_d3d_emote_player(vm, eid, &matrix, out, ow, oh);
    }
}

/// Composite the LayerManager DrawBuffer through the reference software
/// backend's `DrawRect` BM_ALPHA path (texel-centre sampling + tvpgl-style
/// `Lerp8` with `(sa * opa8) >> 8`, even at full opacity).
fn d3d_blit_layer_manager(
    out: &mut [u8],
    ow: usize,
    oh: usize,
    src: &[u8],
    sw: usize,
    sh: usize,
) {
    if sw == 0 || sh == 0 || ow == 0 || oh == 0 {
        return;
    }
    let tex_w_1 = (sw - 1) as i32;
    let tex_h_1 = (sh - 1) as i32;
    let w = ow as f32;
    let h = oh as f32;
    let limit = out.len().min(ow * oh * 4);
    for py in 0..oh {
        let ty = (py as f32 + 0.5) / h;
        let sy = (((ty * tex_h_1 as f32) + 0.5) as i32).clamp(0, tex_h_1) as usize;
        for px in 0..ow {
            let tx = (px as f32 + 0.5) / w;
            let sx = (((tx * tex_w_1 as f32) + 0.5) as i32).clamp(0, tex_w_1) as usize;
            let si = (sy * sw + sx) * 4;
            let di = (py * ow + px) * 4;
            if si + 4 > src.len() || di + 4 > limit {
                continue;
            }
            let sa = src[si + 3] as i32;
            let sopa = (sa * 255) >> 8;
            let lerp = |d: i32, s: i32| (d + (((s - d) * sopa) >> 8)) as u8;
            out[di] = lerp(out[di] as i32, src[si] as i32);
            out[di + 1] = lerp(out[di + 1] as i32, src[si + 1] as i32);
            out[di + 2] = lerp(out[di + 2] as i32, src[si + 2] as i32);
            out[di + 3] = lerp(out[di + 3] as i32, sa);
        }
    }
}

/// Draw the opaque composition (without transition cross-fade) into `out`.
fn compose_frame(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    out: &mut [u8],
    ow: usize,
    oh: usize,
    crossfade: bool,
    include_system_layer: bool,
) -> Result<(), TjsThrow> {
    // Ensure layers have run onUpdate at least once before drawing.
    drive_layers_on_update(vm, dev, None)?;
    let (clear_color, layer_draw_index, layer_manager_index, transition_active, progress, prev_frame) = {
        let st = vm.native_state::<D3DDeviceState>(dev)?;
        (
            st.clear_color,
            st.layer_draw_index,
            st.layer_manager_index,
            st.transition_active,
            st.transition_progress,
            st.prev_frame.clone(),
        )
    };
    fill_argb(out, clear_color);

    let (mut front, mut back) = collect_draw_layers(vm, dev);
    for l in front.drain(..) {
        draw_d3d_layer(vm, dev, l.id, out, ow, oh);
    }
    let active_page = if transition_active {
        if layer_draw_index == 1 { 2 } else { 1 }
    } else {
        layer_draw_index
    };
    if transition_active || active_page == 2 {
        for l in back.drain(..) {
            draw_d3d_layer(vm, dev, l.id, out, ow, oh);
        }
    }

    // Reference DrawDeviceD3D::ComposeScreen composes only the active
    // LayerManager (page selected by LayerDrawIndex, flipped by transitions)
    // plus SystemBaseLayer (manager 3) when the script selects it.
    let roots = window_root_layers(vm, win);
    let mut compose_manager = |idx: i64, out: &mut [u8]| {
        if idx < 0 || idx as usize >= roots.len() {
            return;
        }
        let layers = composite_root_layer_rgba(vm, roots[idx as usize], ow, oh);
        d3d_blit_layer_manager(out, ow, oh, &layers, ow, oh);
    };
    compose_manager(active_page, out);
    if include_system_layer && layer_manager_index == 3 {
        compose_manager(3, out);
    }

    if crossfade && transition_active {
        if let Some(prev) = prev_frame {
            if prev.len() == out.len() && progress < 1.0 {
                let p = progress.clamp(0.0, 1.0) as f32;
                let q = 1.0 - p;
                for i in 0..out.len() {
                    let v = prev[i] as f32 * q + out[i] as f32 * p;
                    out[i] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    composite_window_video_overlays(vm, win, out, ow, oh);

    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok(())
}

fn d3d_compose(vm: &mut Vm, win: ObjId, dev: ObjId, out: &mut Vec<u8>, ow: usize, oh: usize) {
    out.clear();
    out.resize(ow * oh * 4, 0);
    if let Err(e) = compose_frame(vm, win, dev, out, ow, oh, true, true) {
        eprintln!("[drawdeviceD3D] compose failed: {}", e.message());
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
}

fn d3d_input_root(vm: &Vm, win: ObjId, dev: ObjId) -> Option<ObjId> {
    let st = vm.native_state::<D3DDeviceState>(dev).ok()?;
    let roots = window_root_layers(vm, win);
    let idx = st.layer_manager_index;
    if idx >= 0 && (idx as usize) < roots.len() {
        Some(roots[idx as usize])
    } else {
        None
    }
}

struct D3DBackend;

impl WindowDrawDeviceOps for D3DBackend {
    fn matches(&self, vm: &Vm, dev: ObjId) -> bool {
        d3d_ops_matches(vm, dev)
    }
    fn attach_window(&self, vm: &mut Vm, dev: ObjId, win: ObjId, attach: bool) {
        d3d_attach_window(vm, dev, win, attach);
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
        d3d_compose(vm, win, dev, out, ow, oh);
    }
    fn input_root(&self, vm: &Vm, win: ObjId, dev: ObjId) -> Option<ObjId> {
        d3d_input_root(vm, win, dev)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_render(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<krkr_core::render::wgpu_ctx::WgpuHost>,
    ) -> bool {
        gpu::d3d_gpu_render(vm, win, dev, host)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_capture(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<krkr_core::render::wgpu_ctx::WgpuHost>,
    ) -> Option<(u32, u32, Vec<u8>)> {
        gpu::d3d_gpu_capture(vm, win, dev, host)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_capture_start(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<krkr_core::render::wgpu_ctx::WgpuHost>,
    ) -> Option<krkr_core::render::wgpu_ctx::PendingReadback> {
        gpu::d3d_gpu_capture_start(vm, win, dev, host)
    }
    #[cfg(target_arch = "wasm32")]
    fn gpu_capture_async<'a>(
        &'a self,
        vm: &'a mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &'a std::sync::Arc<krkr_core::render::wgpu_ctx::WgpuHost>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Option<(u32, u32, Vec<u8>)>> + 'a>,
    > {
        Box::pin(gpu::d3d_gpu_capture_async(vm, win, dev, host))
    }
}

static DRAW_DEVICE_OPS: D3DBackend = D3DBackend;

// ---------------------------------------------------------------------------
// D3DLayer
// ---------------------------------------------------------------------------

fn d3d_layer_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dev = args
        .first()
        .and_then(|v| v.as_object())
        .filter(|id| vm.native_state::<D3DDeviceState>(*id).is_ok());
    {
        let st = vm.native_state_mut::<D3DLayerState>(this)?;
        st.device = dev;
        st.script_object = Some(this);
    }
    if let Some(dev) = dev {
        if let Ok(dst) = vm.native_state_mut::<D3DDeviceState>(dev) {
            if !dst.layers.contains(&this) {
                dst.layers.push(this);
            }
        }
    }
    Ok(Value::Void)
}

fn d3d_layer_finalize(vm: &mut Vm, this: ObjId) {
    let dev = vm
        .native_state::<D3DLayerState>(this)
        .ok()
        .and_then(|st| st.device);
    if let Some(dev) = dev {
        if let Ok(dst) = vm.native_state_mut::<D3DDeviceState>(dev) {
            dst.layers.retain(|l| *l != this);
        }
    }
    let (pictures, emote_players) = match vm.native_state_mut::<D3DLayerState>(this) {
        Ok(st) => {
            st.device = None;
            st.script_object = None;
            (
                std::mem::take(&mut st.pictures),
                std::mem::take(&mut st.emote_players),
            )
        }
        Err(_) => (Vec::new(), Vec::new()),
    };
    for pid in pictures {
        if let Ok(pst) = vm.native_state_mut::<D3DPictureState>(pid) {
            pst.layer = None;
        }
    }
    for eid in emote_players {
        let _ = vm.invalidate(Value::Object(eid));
    }
}

fn dl_set_matrix(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<D3DLayerState>(this)?;
    for i in 0..16 {
        st.matrix[i] = arg_f64(args, i) as f32;
    }
    Ok(Value::Void)
}
fn dl_finalize(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn dl_get_draw_plane(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DLayerState>(this)?.draw_plane,
    ))
}
fn dl_set_draw_plane(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DLayerState>(this)?.draw_plane = tjs2::ops::to_integer(&val);
    Ok(())
}
fn dl_get_front_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DLayerState>(this)?.front_index,
    ))
}
fn dl_set_front_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DLayerState>(this)?.front_index = tjs2::ops::to_integer(&val);
    Ok(())
}
fn dl_get_back_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DLayerState>(this)?.back_index,
    ))
}
fn dl_set_back_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DLayerState>(this)?.back_index = tjs2::ops::to_integer(&val);
    Ok(())
}
fn dl_const_both(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(DRAW_PLANE_BOTH))
}
fn dl_const_front(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(DRAW_PLANE_FRONT))
}
fn dl_const_back(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(DRAW_PLANE_BACK))
}

native_class! {
    class D3DLayerClass: D3D_LAYER_CLASS {
        name: "D3DLayer";
        state: D3DLayerState;
        construct: d3d_layer_construct;
        finalize: d3d_layer_finalize;
        members: {
            (method "setMatrix" => dl_set_matrix),
            (method "finalize" => dl_finalize),
            (getter "drawPlane" => dl_get_draw_plane),
            (setter "drawPlane" => dl_set_draw_plane),
            (getter "frontIndex" => dl_get_front_index),
            (setter "frontIndex" => dl_set_front_index),
            (getter "backIndex" => dl_get_back_index),
            (setter "backIndex" => dl_set_back_index),
            (static getter "DrawPlaneBoth" => dl_const_both),
            (static getter "DrawPlaneFront" => dl_const_front),
            (static getter "DrawPlaneBack" => dl_const_back),
        }
    }
}

// ---------------------------------------------------------------------------
// D3DImage
// ---------------------------------------------------------------------------

fn d3d_image_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dev = args
        .first()
        .and_then(|v| v.as_object())
        .filter(|id| vm.native_state::<D3DDeviceState>(*id).is_ok());
    vm.native_state_mut::<D3DImageState>(this)?.device = dev;
    Ok(Value::Void)
}
fn d3d_image_finalize(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state_mut::<D3DImageState>(this) {
        st.pixels.clear();
        st.width = 0;
        st.height = 0;
        st.device = None;
    }
}
fn d3d_image_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(layer_id) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    let Ok(src) = vm.native_state::<LayerState>(layer_id) else {
        return Ok(Value::Void);
    };
    let w = src.image_width.max(0);
    let h = src.image_height.max(0);
    if w <= 0 || h <= 0 {
        return Ok(Value::Void);
    }
    let sw = src.image_width as usize;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    let row_bytes = (w as usize) * 4;
    for y in 0..h as usize {
        let sp = y * sw * 4;
        let dp = y * row_bytes;
        if sp + row_bytes <= src.pixels.len() {
            pixels[dp..dp + row_bytes].copy_from_slice(&src.pixels[sp..sp + row_bytes]);
        }
    }
    let st = vm.native_state_mut::<D3DImageState>(this)?;
    st.width = w;
    st.height = h;
    st.pixels = pixels;
    st.version = st.version.wrapping_add(1);
    Ok(Value::Void)
}
fn d3d_image_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D3DImageState>(this)?.width))
}
fn d3d_image_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<D3DImageState>(this)?.height))
}
fn d3d_image_finalize_method(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class D3DImageClass: D3D_IMAGE_CLASS {
        name: "D3DImage";
        state: D3DImageState;
        construct: d3d_image_construct;
        finalize: d3d_image_finalize;
        members: {
            (method "load" => d3d_image_load),
            (method "finalize" => d3d_image_finalize_method),
            (getter "width" => d3d_image_get_width),
            (getter "height" => d3d_image_get_height),
        }
    }
}

// ---------------------------------------------------------------------------
// D3DPicture
// ---------------------------------------------------------------------------

fn d3d_picture_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let layer_id = args
        .first()
        .and_then(|v| v.as_object())
        .filter(|id| vm.native_state::<D3DLayerState>(*id).is_ok());
    let image_id = args
        .get(1)
        .and_then(|v| v.as_object())
        .filter(|id| vm.native_state::<D3DImageState>(*id).is_ok());
    {
        let st = vm.native_state_mut::<D3DPictureState>(this)?;
        st.layer = layer_id;
        st.image = image_id;
    }
    if let Some(lid) = layer_id {
        if let Ok(lst) = vm.native_state_mut::<D3DLayerState>(lid) {
            if !lst.pictures.contains(&this) {
                lst.pictures.push(this);
            }
            lst.updated = false;
        }
    }
    Ok(Value::Void)
}

fn d3d_picture_finalize(vm: &mut Vm, this: ObjId) {
    let layer = vm
        .native_state::<D3DPictureState>(this)
        .ok()
        .and_then(|st| st.layer);
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state_mut::<D3DLayerState>(lid) {
            lst.pictures.retain(|p| *p != this);
        }
    }
    if let Ok(st) = vm.native_state_mut::<D3DPictureState>(this) {
        st.layer = None;
        st.image = None;
    }
}

fn d3d_picture_assign_range(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let sx = arg_i64(args, 0);
    let sy = arg_i64(args, 1);
    let sw = arg_i64(args, 2);
    let sh = arg_i64(args, 3);
    let dx = arg_i64(args, 4);
    let dy = arg_i64(args, 5);
    let st = vm.native_state_mut::<D3DPictureState>(this)?;
    st.src_x = sx;
    st.src_y = sy;
    st.src_w = sw;
    st.src_h = sh;
    st.dst_x = dx;
    st.dst_y = dy;
    Ok(Value::Void)
}
fn d3d_picture_set_coord(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_f64(args, 0);
    let y = arg_f64(args, 1);
    let st = vm.native_state_mut::<D3DPictureState>(this)?;
    st.coord_x = x;
    st.coord_y = y;
    Ok(Value::Void)
}
fn d3d_picture_finalize_method(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn d3d_picture_get_blend_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DPictureState>(this)?.blend_mode,
    ))
}
fn d3d_picture_set_blend_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DPictureState>(this)?.blend_mode =
        tjs2::ops::to_integer(&val);
    Ok(())
}
fn d3d_picture_get_opacity(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<D3DPictureState>(this)?.opacity,
    ))
}
fn d3d_picture_set_opacity(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DPictureState>(this)?.opacity = tjs2::ops::to_integer(&val);
    Ok(())
}

native_class! {
    class D3DPictureClass: D3D_PICTURE_CLASS {
        name: "D3DPicture";
        state: D3DPictureState;
        construct: d3d_picture_construct;
        finalize: d3d_picture_finalize;
        members: {
            (method "assignImageRange" => d3d_picture_assign_range),
            (method "setCoord" => d3d_picture_set_coord),
            (method "finalize" => d3d_picture_finalize_method),
            (getter "blendMode" => d3d_picture_get_blend_mode),
            (setter "blendMode" => d3d_picture_set_blend_mode),
            (getter "opacity" => d3d_picture_get_opacity),
            (setter "opacity" => d3d_picture_set_opacity),
        }
    }
}

// ---------------------------------------------------------------------------
// Layer attach properties: drawPlane / frontIndex / backIndex
// ---------------------------------------------------------------------------

fn ensure_layer_attach(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    if vm.native_state::<LayerD3DAttachState>(this).is_err() {
        vm.attach_native_component(
            this,
            &LAYER_D3D_ATTACH_CLASS,
            Box::new(LayerD3DAttachState::default()),
        )?;
    }
    Ok(())
}

fn la_get_draw_plane(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state::<LayerD3DAttachState>(this) {
        return Ok(Value::Integer(st.draw_plane));
    }
    Ok(Value::Integer(0))
}
fn la_set_draw_plane(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    ensure_layer_attach(vm, this)?;
    vm.native_state_mut::<LayerD3DAttachState>(this)?.draw_plane = v;
    Ok(())
}
fn la_get_front_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state::<LayerD3DAttachState>(this) {
        return Ok(Value::Integer(st.front_index));
    }
    Ok(Value::Integer(0))
}
fn la_set_front_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    ensure_layer_attach(vm, this)?;
    vm.native_state_mut::<LayerD3DAttachState>(this)?.front_index = v;
    Ok(())
}
fn la_get_back_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state::<LayerD3DAttachState>(this) {
        return Ok(Value::Integer(st.back_index));
    }
    Ok(Value::Integer(0))
}
fn la_set_back_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    ensure_layer_attach(vm, this)?;
    vm.native_state_mut::<LayerD3DAttachState>(this)?.back_index = v;
    Ok(())
}

const LAYER_D3D_ATTACH_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "drawPlane",
        flags: tjs2::MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(la_get_draw_plane),
            set: Some(la_set_draw_plane),
        },
    },
    NativeMemberDef {
        name: "frontIndex",
        flags: tjs2::MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(la_get_front_index),
            set: Some(la_set_front_index),
        },
    },
    NativeMemberDef {
        name: "backIndex",
        flags: tjs2::MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(la_get_back_index),
            set: Some(la_set_back_index),
        },
    },
];

// ---------------------------------------------------------------------------
// D3DEmotePlayer (wraps the shared emoteplayer runtime)
// ---------------------------------------------------------------------------

struct D3DEmotePlayerState {
    layer: Option<ObjId>,
    device: Option<ObjId>,
    rm: Option<ObjId>,
    core: Option<ObjId>,
    show: bool,
    smoothing: bool,
    mesh_division_ratio: f64,
    bust_scale: f64,
    hair_scale: f64,
    parts_scale: f64,
    animating: bool,
    hit: Option<crate::emoteplayer::D3DPlayerHit>,
}

impl Default for D3DEmotePlayerState {
    fn default() -> Self {
        D3DEmotePlayerState {
            layer: None,
            device: None,
            rm: None,
            core: None,
            show: false,
            smoothing: true,
            mesh_division_ratio: 1.0,
            bust_scale: 1.0,
            hair_scale: 1.0,
            parts_scale: 1.0,
            animating: false,
            hit: None,
        }
    }
}

impl tjs2::NativeState for D3DEmotePlayerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        out.extend(self.layer);
        out.extend(self.device);
        out.extend(self.rm);
        out.extend(self.core);
    }
}

fn d3d_emote_resolve_layer(vm: &Vm, v: &Value) -> Option<ObjId> {
    let id = v.as_object()?;
    if vm.native_state::<D3DLayerState>(id).is_ok() {
        Some(id)
    } else {
        None
    }
}

fn d3d_emote_attach_layer(vm: &mut Vm, layer: Option<ObjId>, id: ObjId) {
    if let Some(l) = layer {
        if let Ok(lst) = vm.native_state_mut::<D3DLayerState>(l) {
            if !lst.emote_players.contains(&id) {
                lst.emote_players.push(id);
            }
        }
    }
}

fn d3d_emote_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let layer = args.first().and_then(|v| d3d_emote_resolve_layer(vm, v));
    let device = layer.and_then(|l| {
        vm.native_state::<D3DLayerState>(l)
            .ok()
            .and_then(|s| s.device)
    });
    let rm = crate::emoteplayer::new_internal_emote_rm(vm)?;
    let core = crate::emoteplayer::new_internal_emote_player(vm, rm)?;
    {
        let st = vm.native_state_mut::<D3DEmotePlayerState>(this)?;
        st.layer = layer;
        st.device = device;
        st.rm = Some(rm);
        st.core = Some(core);
    }
    d3d_emote_attach_layer(vm, layer, this);
    Ok(Value::Void)
}

fn d3d_emote_create_instance(
    vm: &mut Vm,
    layer: Option<ObjId>,
    shared_rm: Option<ObjId>,
) -> Result<ObjId, TjsThrow> {
    let rm = match shared_rm {
        Some(r) => r,
        None => crate::emoteplayer::new_internal_emote_rm(vm)?,
    };
    let core = crate::emoteplayer::new_internal_emote_player(vm, rm)?;
    let device = layer.and_then(|l| {
        vm.native_state::<D3DLayerState>(l)
            .ok()
            .and_then(|s| s.device)
    });
    let state = D3DEmotePlayerState {
        layer,
        device,
        rm: Some(rm),
        core: Some(core),
        ..D3DEmotePlayerState::default()
    };
    let id = vm.new_native_instance(&D3D_EMOTE_PLAYER_CLASS, Box::new(state))?;
    d3d_emote_attach_layer(vm, layer, id);
    Ok(id)
}

fn d3d_emote_core(vm: &Vm, this: ObjId) -> Option<ObjId> {
    vm.native_state::<D3DEmotePlayerState>(this)
        .ok()
        .and_then(|s| s.core)
}

fn d3d_emote_rm(vm: &Vm, this: ObjId) -> Option<ObjId> {
    vm.native_state::<D3DEmotePlayerState>(this)
        .ok()
        .and_then(|s| s.rm)
}

fn d3d_emote_call(
    vm: &mut Vm,
    target: Option<ObjId>,
    name: &str,
    args: Vec<Value>,
) -> Option<Value> {
    let id = target?;
    vm.call_method(Value::Object(id), name, args).ok()
}

fn d3d_emote_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rm = d3d_emote_rm(vm, this);
    let core = d3d_emote_core(vm, this);
    if let Some(rm) = rm {
        for a in args {
            let path = tjs2::ops::to_string(a);
            let _ = vm.call_method(Value::Object(rm), "load", vec![Value::string(path)]);
        }
    }
    if let Some(core) = core {
        let _ = vm.call_method(
            Value::Object(core),
            "play",
            vec![Value::string(""), Value::Integer(0)],
        );
    }
    if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(this) {
        st.animating = true;
    }
    Ok(Value::Void)
}

fn d3d_emote_show(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.show = true;
    Ok(Value::Void)
}

fn d3d_emote_skip(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(vm, core, "skip", vec![]);
    Ok(Value::Void)
}

fn d3d_emote_pass(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(vm, core, "pass", vec![]);
    Ok(Value::Void)
}

fn d3d_emote_progress(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let frames = arg_f64(args, 0);
    let (core, bust, hair, parts) = {
        let st = vm.native_state::<D3DEmotePlayerState>(this)?;
        (st.core, st.bust_scale, st.hair_scale, st.parts_scale)
    };
    if let Some(core) = core {
        let obj = Value::Object(core);
        let _ = vm.set_prop_value(&obj, "bustScale", Value::Real(bust));
        let _ = vm.set_prop_value(&obj, "hairScale", Value::Real(hair));
        let _ = vm.set_prop_value(&obj, "partsScale", Value::Real(parts));
        let _ = vm.call_method(obj, "progress", vec![Value::Real(frames * 1000.0 / 60.0)]);
        let animating = vm
            .get_prop_value(&Value::Object(core), "animating")
            .map(|v| tjs2::ops::truthy(&v))
            .unwrap_or(false);
        if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(this) {
            st.animating = animating;
        }
    }
    Ok(Value::Void)
}

fn d3d_emote_set_coord(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_f64(args, 0);
    let y = arg_f64(args, 1);
    let t = arg_f64(args, 3);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "setCoord",
        vec![Value::Real(x), Value::Real(y), Value::Real(t)],
    );
    Ok(Value::Void)
}

fn d3d_emote_set_rot(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let angle = arg_f64(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "setRotate",
        vec![Value::Real(angle), Value::Real(time), Value::Real(easing)],
    );
    Ok(Value::Void)
}

fn d3d_emote_set_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let scale = arg_f64(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "setScale",
        vec![Value::Real(scale), Value::Real(time), Value::Real(easing)],
    );
    Ok(Value::Void)
}

fn d3d_emote_set_color(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let color = arg_i64(args, 0);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(vm, core, "setColor", vec![Value::Integer(color)]);
    Ok(Value::Void)
}

fn d3d_emote_set_variable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let value = arg_f64(args, 1);
    let time = arg_f64(args, 2);
    let accel = arg_f64(args, 3);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "setVariable",
        vec![
            Value::string(name),
            Value::Real(value),
            Value::Real(time),
            Value::Real(accel),
        ],
    );
    Ok(Value::Void)
}

fn d3d_emote_get_variable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let core = d3d_emote_core(vm, this);
    if let Some(v) = d3d_emote_call(vm, core, "getVariable", vec![Value::string(name)]) {
        return Ok(Value::Real(tjs2::ops::to_real(&v)));
    }
    Ok(Value::Real(0.0))
}

fn d3d_emote_hit_common(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    local: bool,
) -> Result<Value, TjsThrow> {
    if args.len() != 2 && args.len() != 3 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let (label, x, y) = if args.len() == 3 {
        (
            Some(arg_str(args, 0)),
            arg_f64(args, 1) as f32,
            arg_f64(args, 2) as f32,
        )
    } else {
        (None, arg_f64(args, 0) as f32, arg_f64(args, 1) as f32)
    };
    let (show, core, hit) = {
        let st = vm.native_state::<D3DEmotePlayerState>(this)?;
        (st.show, st.core, st.hit)
    };
    let ok = match (show, core, hit) {
        (true, Some(core), Some(hit)) => {
            crate::emoteplayer::d3d_emote_hit(vm, core, &hit, label.as_deref(), x, y, local)
        }
        _ => false,
    };
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn d3d_emote_contains(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    d3d_emote_hit_common(vm, this, args, true)
}

fn d3d_emote_hit_test(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    d3d_emote_hit_common(vm, this, args, false)
}

fn d3d_emote_start_wind(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let start = arg_f64(args, 0);
    let goal = arg_f64(args, 1);
    let speed = arg_f64(args, 2);
    let pmin = arg_f64(args, 3);
    let pmax = arg_f64(args, 4);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "startWind",
        vec![
            Value::Real(start),
            Value::Real(goal),
            Value::Real(speed),
            Value::Real(pmin),
            Value::Real(pmax),
        ],
    );
    Ok(Value::Void)
}

fn d3d_emote_stop_wind(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(vm, core, "stopWind", vec![]);
    Ok(Value::Void)
}

fn d3d_emote_play_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let flags = arg_i64(args, 1);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "playTimeline",
        vec![Value::string(name), Value::Integer(flags)],
    );
    Ok(Value::Void)
}

fn d3d_emote_stop_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(vm, core, "stopTimeline", vec![Value::string(name)]);
    Ok(Value::Void)
}

fn d3d_emote_fade_out_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "fadeOutTimeline",
        vec![Value::string(name), Value::Real(time), Value::Real(easing)],
    );
    Ok(Value::Void)
}

fn d3d_emote_set_timeline_blend(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let ratio = arg_f64(args, 1);
    let time = arg_f64(args, 2);
    let easing = arg_f64(args, 3);
    let core = d3d_emote_core(vm, this);
    let _ = d3d_emote_call(
        vm,
        core,
        "setTimelineBlendRatio",
        vec![
            Value::string(name),
            Value::Real(ratio),
            Value::Real(time),
            Value::Real(easing),
        ],
    );
    Ok(Value::Void)
}

fn d3d_emote_is_timeline_playing(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let core = d3d_emote_core(vm, this);
    let playing = d3d_emote_call(vm, core, "getTimelinePlaying", vec![Value::string(name)])
        .map(|v| tjs2::ops::truthy(&v))
        .unwrap_or(false);
    Ok(Value::bool(playing))
}

fn d3d_emote_playing_info(vm: &mut Vm, this: ObjId) -> Vec<Value> {
    let core = d3d_emote_core(vm, this);
    let v = d3d_emote_call(vm, core, "getPlayingTimelineInfoList", vec![]);
    let arr = v.and_then(|x| x.as_object());
    arr.and_then(|id| vm.array_items(id)).unwrap_or_default()
}

fn d3d_emote_get_timeline_blend(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let items = d3d_emote_playing_info(vm, this);
    for item in items {
        let Some(dict) = item.as_object() else {
            continue;
        };
        let label = vm
            .get_prop_value(&Value::Object(dict), "label")
            .map(|v| tjs2::ops::to_string(&v))
            .unwrap_or_default();
        if label == name {
            let ratio = vm
                .get_prop_value(&Value::Object(dict), "blendRatio")
                .map(|v| tjs2::ops::to_real(&v))
                .unwrap_or(0.0);
            return Ok(Value::Real(ratio));
        }
    }
    Ok(Value::Real(0.0))
}

fn d3d_emote_label_list(vm: &mut Vm, this: ObjId, method: &str) -> Vec<Value> {
    let core = d3d_emote_core(vm, this);
    let v = d3d_emote_call(vm, core, method, vec![]);
    let arr = v.and_then(|x| x.as_object());
    arr.and_then(|id| vm.array_items(id)).unwrap_or_default()
}

fn d3d_emote_count_main_timelines(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    let n = d3d_emote_label_list(vm, this, "getMainTimelineLabelList").len();
    Ok(Value::Integer(n as i64))
}

fn d3d_emote_get_main_timeline_label(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let i = arg_i64(args, 0);
    let items = d3d_emote_label_list(vm, this, "getMainTimelineLabelList");
    let label = items
        .get(i.max(0) as usize)
        .map(|v| tjs2::ops::to_string(v))
        .unwrap_or_default();
    Ok(Value::string(label))
}

fn d3d_emote_count_diff_timelines(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    let n = d3d_emote_label_list(vm, this, "getDiffTimelineLabelList").len();
    Ok(Value::Integer(n as i64))
}

fn d3d_emote_get_diff_timeline_label(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let i = arg_i64(args, 0);
    let items = d3d_emote_label_list(vm, this, "getDiffTimelineLabelList");
    let label = items
        .get(i.max(0) as usize)
        .map(|v| tjs2::ops::to_string(v))
        .unwrap_or_default();
    Ok(Value::string(label))
}

fn d3d_emote_count_playing_timelines(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        d3d_emote_playing_info(vm, this).len() as i64
    ))
}

fn d3d_emote_get_playing_label(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let i = arg_i64(args, 0);
    let items = d3d_emote_playing_info(vm, this);
    let label = items
        .get(i.max(0) as usize)
        .and_then(|it| it.as_object())
        .and_then(|dict| vm.get_prop_value(&Value::Object(dict), "label").ok())
        .map(|v| tjs2::ops::to_string(&v))
        .unwrap_or_default();
    Ok(Value::string(label))
}

fn d3d_emote_get_playing_flags(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let i = arg_i64(args, 0);
    let items = d3d_emote_playing_info(vm, this);
    let flags = items
        .get(i.max(0) as usize)
        .and_then(|it| it.as_object())
        .and_then(|dict| vm.get_prop_value(&Value::Object(dict), "flags").ok())
        .map(|v| tjs2::ops::to_integer(&v))
        .unwrap_or(0);
    Ok(Value::Integer(flags))
}

fn d3d_emote_clone(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let newlayer = args.first().and_then(|v| d3d_emote_resolve_layer(vm, v));
    let (shared_rm, src_core, show, smoothing, ratio, bust, hair, parts, animating) = {
        let st = vm.native_state::<D3DEmotePlayerState>(this)?;
        (
            st.rm,
            st.core,
            st.show,
            st.smoothing,
            st.mesh_division_ratio,
            st.bust_scale,
            st.hair_scale,
            st.parts_scale,
            st.animating,
        )
    };
    let new_id = d3d_emote_create_instance(vm, newlayer, shared_rm)?;
    let dst_core = d3d_emote_core(vm, new_id);
    if let (Some(src), Some(dst)) = (src_core, dst_core) {
        let state = vm
            .call_method(Value::Object(src), "serialize", vec![])
            .unwrap_or(Value::Void);
        if let Ok(v) = vm.get_prop_value(&Value::Object(src), "motionKey") {
            let _ = vm.set_prop_value(&Value::Object(dst), "motionKey", v);
        }
        let _ = vm.call_method(
            Value::Object(dst),
            "play",
            vec![Value::string(""), Value::Integer(0)],
        );
        if let Ok(v) = vm.get_prop_value(&Value::Object(src), "tickCount") {
            let _ = vm.set_prop_value(&Value::Object(dst), "tickCount", v);
        }
        if let Ok(v) = vm.get_prop_value(&Value::Object(src), "speed") {
            let _ = vm.set_prop_value(&Value::Object(dst), "speed", v);
        }
        let _ = vm.call_method(Value::Object(dst), "unserialize", vec![state]);
    }
    if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(new_id) {
        st.show = show;
        st.smoothing = smoothing;
        st.mesh_division_ratio = ratio;
        st.bust_scale = bust;
        st.hair_scale = hair;
        st.parts_scale = parts;
        st.animating = animating;
    }
    Ok(Value::Object(new_id))
}

fn d3d_emote_finalize(vm: &mut Vm, this: ObjId) {
    let layer = vm
        .native_state::<D3DEmotePlayerState>(this)
        .ok()
        .and_then(|s| s.layer);
    if let Some(l) = layer {
        if let Ok(lst) = vm.native_state_mut::<D3DLayerState>(l) {
            lst.emote_players.retain(|p| *p != this);
        }
    }
    if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(this) {
        st.layer = None;
        st.device = None;
        st.rm = None;
        st.core = None;
        st.hit = None;
    }
}

fn d3d_emote_finalize_method(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    d3d_emote_finalize(vm, this);
    Ok(Value::Void)
}

fn de_get_animating(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(
        vm.native_state::<D3DEmotePlayerState>(this)?.animating,
    ))
}
fn de_set_animating(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.animating = tjs2::ops::truthy(&val);
    Ok(())
}
fn de_get_smoothing(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(
        vm.native_state::<D3DEmotePlayerState>(this)?.smoothing,
    ))
}
fn de_set_smoothing(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.smoothing = tjs2::ops::truthy(&val);
    Ok(())
}
fn de_get_mesh_division_ratio(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DEmotePlayerState>(this)?
            .mesh_division_ratio,
    ))
}
fn de_set_mesh_division_ratio(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.mesh_division_ratio =
        tjs2::ops::to_real(&val);
    Ok(())
}
fn de_get_bust_scale(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DEmotePlayerState>(this)?.bust_scale,
    ))
}
fn de_set_bust_scale(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.bust_scale = tjs2::ops::to_real(&val);
    Ok(())
}
fn de_get_hair_scale(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DEmotePlayerState>(this)?.hair_scale,
    ))
}
fn de_set_hair_scale(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.hair_scale = tjs2::ops::to_real(&val);
    Ok(())
}
fn de_get_parts_scale(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<D3DEmotePlayerState>(this)?.parts_scale,
    ))
}
fn de_set_parts_scale(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<D3DEmotePlayerState>(this)?.parts_scale = tjs2::ops::to_real(&val);
    Ok(())
}

native_class! {
    class D3DEmotePlayerClass: D3D_EMOTE_PLAYER_CLASS {
        name: "D3DEmotePlayer";
        state: D3DEmotePlayerState;
        construct: d3d_emote_construct;
        finalize: d3d_emote_finalize;
        members: {
            (method "load" => d3d_emote_load),
            (method "show" => d3d_emote_show),
            (method "clone" => d3d_emote_clone),
            (method "skip" => d3d_emote_skip),
            (method "pass" => d3d_emote_pass),
            (method "progress" => d3d_emote_progress),
            (method "setCoord" => d3d_emote_set_coord),
            (method "setRot" => d3d_emote_set_rot),
            (method "setScale" => d3d_emote_set_scale),
            (method "setColor" => d3d_emote_set_color),
            (method "setVariable" => d3d_emote_set_variable),
            (method "getVariable" => d3d_emote_get_variable),
            (method "contains" => d3d_emote_contains),
            (method "hitTest" => d3d_emote_hit_test),
            (method "startWind" => d3d_emote_start_wind),
            (method "stopWind" => d3d_emote_stop_wind),
            (method "playTimeline" => d3d_emote_play_timeline),
            (method "stopTimeline" => d3d_emote_stop_timeline),
            (method "fadeOutTimeline" => d3d_emote_fade_out_timeline),
            (method "setTimelineBlendRatio" => d3d_emote_set_timeline_blend),
            (method "isTimelinePlaying" => d3d_emote_is_timeline_playing),
            (method "getTimelineBlendRatio" => d3d_emote_get_timeline_blend),
            (method "countMainTimelines" => d3d_emote_count_main_timelines),
            (method "getMainTimelineLabelAt" => d3d_emote_get_main_timeline_label),
            (method "countDiffTimelines" => d3d_emote_count_diff_timelines),
            (method "getDiffTimelineLabelAt" => d3d_emote_get_diff_timeline_label),
            (method "countPlayingTimelines" => d3d_emote_count_playing_timelines),
            (method "getPlayingTimelineLabelAt" => d3d_emote_get_playing_label),
            (method "getPlayingTimelineFlagsAt" => d3d_emote_get_playing_flags),
            (method "finalize" => d3d_emote_finalize_method),
            (getter "animating" => de_get_animating),
            (setter "animating" => de_set_animating),
            (getter "smoothing" => de_get_smoothing),
            (setter "smoothing" => de_set_smoothing),
            (getter "meshDivisionRatio" => de_get_mesh_division_ratio),
            (setter "meshDivisionRatio" => de_set_mesh_division_ratio),
            (getter "bustScale" => de_get_bust_scale),
            (setter "bustScale" => de_set_bust_scale),
            (getter "hairScale" => de_get_hair_scale),
            (setter "hairScale" => de_set_hair_scale),
            (getter "partsScale" => de_get_parts_scale),
            (setter "partsScale" => de_set_parts_scale),
        }
    }
}

fn draw_d3d_emote_player(
    vm: &mut Vm,
    eid: ObjId,
    matrix: &[f32; 16],
    out: &mut [u8],
    ow: usize,
    oh: usize,
) {
    let (core, dev_w, dev_h) = {
        let Ok(st) = vm.native_state::<D3DEmotePlayerState>(eid) else {
            return;
        };
        if !st.show {
            return;
        }
        let Some(core) = st.core else {
            return;
        };
        let (mut dw, mut dh) = (0i64, 0i64);
        if let Some(dev) = st.device {
            if let Ok(dst) = vm.native_state::<D3DDeviceState>(dev) {
                dw = dst.width;
                dh = dst.height;
            }
        }
        (core, dw, dh)
    };
    let w = if dev_w > 0 { dev_w as usize } else { ow };
    let h = if dev_h > 0 { dev_h as usize } else { oh };
    let layer_mat = Matrix4::from_values(
        matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5], matrix[6], matrix[7],
        matrix[8], matrix[9], matrix[10], matrix[11], matrix[12], matrix[13], matrix[14],
        matrix[15],
    );
    let transform = emote_translate(
        &Matrix4::identity(),
        w as f32 * 0.5,
        h as f32 * 0.5,
        0.0,
    )
    .mul_mat4(&layer_mat);
    if let Ok(Some(hit)) =
        crate::emoteplayer::d3d_emote_draw_direct(vm, core, out, w, h, transform)
    {
        if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(eid) {
            st.hit = Some(hit);
            st.animating = hit.animating;
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin registration
// ---------------------------------------------------------------------------

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let _ = krkr_core::main::plugin::link_plugin(ctx.vm(), "emoteplayer.dll");
    ctx.register_native_class(&D3D_DEVICE_D3D_CLASS)?;
    ctx.register_native_class(&D3D_CLASS)?;
    ctx.register_native_class(&D3D_LAYER_CLASS)?;
    ctx.register_native_class(&D3D_IMAGE_CLASS)?;
    ctx.register_native_class(&D3D_PICTURE_CLASS)?;
    ctx.register_native_class(&D3D_EMOTE_PLAYER_CLASS)?;
    ctx.attach_native_members("Layer", LAYER_D3D_ATTACH_MEMBERS)?;
    register_window_draw_device_ops(&DRAW_DEVICE_OPS);
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "drawdeviceD3D.dll",
    register,
    unregister: None,
};

pub static PLUGIN_Z: PluginDef = PluginDef {
    name: "drawdeviceD3DZ.dll",
    register,
    unregister: None,
};
