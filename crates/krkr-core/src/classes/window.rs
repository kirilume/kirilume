//! Window native class and its BasicDrawDevice / PassThroughDrawDevice classes.

use std::sync::Mutex;

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::layer_core::LayerState;
use crate::main::host::{arg_i64, arg_str, host_handle};

#[derive(Clone)]
pub struct TouchPoint {
    pub start_x: i64,
    pub start_y: i64,
    pub x: i64,
    pub y: i64,
    pub id: i64,
}

impl Default for TouchPoint {
    fn default() -> Self {
        TouchPoint {
            start_x: 0,
            start_y: 0,
            x: 0,
            y: 0,
            id: 0,
        }
    }
}

#[derive(Clone)]
pub struct WindowState {
    pub width: i64,
    pub height: i64,
    pub inner_width: i64,
    pub inner_height: i64,
    pub left: i64,
    pub top: i64,
    pub caption: String,
    pub visible: bool,
    pub border_style: i64,
    pub inner_sunken: bool,
    pub show_scroll_bars: bool,
    pub focused_layer: Option<ObjId>,
    pub primary_layer: Option<ObjId>,
    pub root_layers: Vec<ObjId>,
    pub added: Vec<ObjId>,
    pub zoom_num: i64,
    pub zoom_den: i64,
    pub full_screen: bool,
    pub wait_vsync: bool,
    pub modal: bool,
    pub in_modal: bool,
    pub modal_result: i64,
    pub program_closing: bool,
    pub closing: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub title_override: Option<String>,
    pub modal_layers: Vec<ObjId>,
    pub focus_change_lock: bool,
    pub capture_layer: Option<ObjId>,
    pub touch_capture: Vec<(u32, ObjId)>,
    pub min_width: i64,
    pub min_height: i64,
    pub max_width: i64,
    pub max_height: i64,
    pub focusable: bool,
    pub stay_on_top: bool,
    pub use_mouse_key: bool,
    pub trap_key: bool,
    pub ime_mode: i64,
    pub mouse_cursor_state: i64,
    pub mouse_cursor_hidden: bool,
    pub hint_delay: i64,
    pub enable_touch: bool,
    pub display_orientation: i64,
    pub display_rotate: i64,
    pub touch_scale_threshold: f64,
    pub touch_rotate_threshold: f64,
    pub draw_device: Option<ObjId>,
    pub menu: Option<ObjId>,
    pub close_query_result: Option<bool>,
    pub active: bool,
    pub touch_points: Vec<TouchPoint>,
    pub last_mouse_time: i64,
    pub last_mouse_x: f64,
    pub last_mouse_y: f64,
    pub mouse_vel_x: f64,
    pub mouse_vel_y: f64,
    pub mouse_speed: f64,
    pub mouse_velocity: crate::main::velocity::VelocityTracker,
    pub touch_velocity: crate::main::velocity::VelocityTrackers,
    pub mouse_left_emulated_pushed: bool,
    pub mouse_right_emulated_pushed: bool,
    pub last_mouse_sent: Option<ObjId>,
    pub last_mouse_move_x: i64,
    pub last_mouse_move_y: i64,
    pub release_capture_called: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        WindowState {
            width: 0,
            height: 0,
            inner_width: 0,
            inner_height: 0,
            left: 0,
            top: 0,
            caption: String::new(),
            visible: false,
            border_style: 0,
            inner_sunken: false,
            show_scroll_bars: false,
            focused_layer: None,
            primary_layer: None,
            root_layers: Vec::new(),
            added: Vec::new(),
            zoom_num: 1000,
            zoom_den: 1000,
            full_screen: false,
            wait_vsync: false,
            modal: false,
            in_modal: false,
            modal_result: 0,
            program_closing: false,
            closing: false,
            maximized: false,
            minimized: false,
            title_override: None,
            modal_layers: Vec::new(),
            focus_change_lock: false,
            capture_layer: None,
            touch_capture: Vec::new(),
            min_width: 0,
            min_height: 0,
            max_width: 0,
            max_height: 0,
            focusable: true,
            stay_on_top: false,
            use_mouse_key: false,
            trap_key: false,
            ime_mode: 0,
            mouse_cursor_state: 0,
            mouse_cursor_hidden: false,
            hint_delay: 500,
            enable_touch: false,
            display_orientation: 0,
            display_rotate: 0,
            touch_scale_threshold: 0.5,
            touch_rotate_threshold: 0.5,
            draw_device: None,
            menu: None,
            close_query_result: None,
            active: true,
            touch_points: Vec::new(),
            last_mouse_time: 0,
            last_mouse_x: 0.0,
            last_mouse_y: 0.0,
            mouse_vel_x: 0.0,
            mouse_vel_y: 0.0,
            mouse_speed: 0.0,
            mouse_velocity: crate::main::velocity::VelocityTracker::default(),
            touch_velocity: crate::main::velocity::VelocityTrackers::default(),
            mouse_left_emulated_pushed: false,
            mouse_right_emulated_pushed: false,
            last_mouse_sent: None,
            last_mouse_move_x: 0,
            last_mouse_move_y: 0,
            release_capture_called: false,
        }
    }
}

fn gc_push_opt(id: Option<ObjId>, out: &mut Vec<ObjId>) {
    if let Some(id) = id {
        out.push(id);
    }
}

pub(crate) fn window_gc_state(st: &WindowState, out: &mut Vec<ObjId>) {
    gc_push_opt(st.focused_layer, out);
    gc_push_opt(st.primary_layer, out);
    out.extend(st.root_layers.iter().copied());
    out.extend(st.added.iter().copied());
    out.extend(st.modal_layers.iter().copied());
    gc_push_opt(st.capture_layer, out);
    out.extend(st.touch_capture.iter().map(|(_, id)| *id));
    gc_push_opt(st.draw_device, out);
    gc_push_opt(st.menu, out);
    gc_push_opt(st.last_mouse_sent, out);
}

impl tjs2::NativeState for WindowState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        window_gc_state(self, out);
    }
}

impl tjs2::NativeState for BasicDrawDeviceState {}

/// One root layer view handed to the generic wgpu layer renderer.
///
/// Core renders the root tree into `dest_*` (scaling its bitmap rect onto the
/// destination) using `target_type` as the destination layer type. Draw
/// devices that need custom multi-manager layouts (view rects, ordering,
/// alpha-preserving main buffers, ...) compute this plan in their own crate.
#[derive(Clone, Copy)]
pub struct GpuRootView {
    pub root: ObjId,
    pub dest_x: i64,
    pub dest_y: i64,
    pub dest_w: i64,
    pub dest_h: i64,
    pub opacity: u32,
    pub target_type: i64,
}

/// Generic hook for a plugin-provided window draw device.
///
/// Core only owns the trait, the registration table and generic layer-tree
/// rendering primitives; device semantics (composition order, view rects,
/// clear color, GPU plans, ...) live in the plugin implementation.
pub trait WindowDrawDeviceOps: Sync {
    fn matches(&self, vm: &Vm, dev: ObjId) -> bool;
    /// Called when a window selects/clears this device (`Window.drawDevice`).
    fn attach_window(&self, vm: &mut Vm, dev: ObjId, win: ObjId, attach: bool);
    /// Compose a full RGBA frame for `win` using `dev` into `out`.
    fn compose(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        out: &mut Vec<u8>,
        ow: usize,
        oh: usize,
    );
    /// Input/hit-test root for this window. `None` keeps all-roots search.
    fn input_root(&self, vm: &Vm, win: ObjId, dev: ObjId) -> Option<ObjId>;
    /// Optional GPU render plan for the device's multi-manager layout.
    fn gpu_views(
        &self,
        _vm: &mut Vm,
        _win: ObjId,
        _dev: ObjId,
        _ow: u32,
        _oh: u32,
    ) -> Option<Vec<GpuRootView>> {
        None
    }
    /// Clear color (0xAARRGGBB) used by the generic wgpu frame renderer.
    fn gpu_clear_color(&self, _vm: &Vm, _win: ObjId, _dev: ObjId) -> u32 {
        0xFF000000
    }
    /// Default GPU frame path: renders `gpu_views` through the generic wgpu
    /// layer renderer. Devices with a fully custom GPU pipeline override this.
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_render(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<crate::render::wgpu_ctx::WgpuHost>,
    ) -> bool {
        let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
        let Some(views) = self.gpu_views(vm, win, dev, ow, oh) else {
            return false;
        };
        let clear = self.gpu_clear_color(vm, win, dev);
        crate::render::wgpu_layers::render_window_views(vm, win, host, ow, oh, &views, clear, true)
            .is_some()
    }
    /// wasm: async GPU capture. WebGPU readback (`map_async`) resolves via
    /// the browser event loop, so the web host awaits it instead of blocking.
    #[cfg(target_arch = "wasm32")]
    fn gpu_capture_async<'a>(
        &'a self,
        vm: &'a mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &'a std::sync::Arc<crate::render::wgpu_ctx::WgpuHost>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Option<(u32, u32, Vec<u8>)>> + 'a>,
    > {
        Box::pin(async move {
            let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
            let views = self.gpu_views(vm, win, dev, ow, oh)?;
            let clear = self.gpu_clear_color(vm, win, dev);
            crate::render::wgpu_layers::capture_window_views_async(
                vm, win, host, ow, oh, &views, clear,
            )
            .await
        })
    }
    /// Default GPU capture path based on `gpu_views`.
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_capture(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<crate::render::wgpu_ctx::WgpuHost>,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
        let views = self.gpu_views(vm, win, dev, ow, oh)?;
        let clear = self.gpu_clear_color(vm, win, dev);
        crate::render::wgpu_layers::capture_window_views(vm, win, host, ow, oh, &views, clear)
    }
    /// Start an asynchronous GPU capture whose pixels are collected later by
    /// PendingReadback::finish. Returning None keeps the synchronous path.
    #[cfg(not(target_arch = "wasm32"))]
    fn gpu_capture_start(
        &self,
        vm: &mut Vm,
        win: ObjId,
        dev: ObjId,
        host: &std::sync::Arc<crate::render::wgpu_ctx::WgpuHost>,
    ) -> Option<crate::render::wgpu_ctx::PendingReadback> {
        let _ = (vm, win, dev, host);
        None
    }
}

fn window_draw_device_registry(
) -> &'static std::sync::Mutex<Vec<&'static dyn WindowDrawDeviceOps>> {
    static OPS: std::sync::OnceLock<Mutex<Vec<&'static dyn WindowDrawDeviceOps>>> =
        std::sync::OnceLock::new();
    OPS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Register a plugin draw-device backend (idempotent per static instance).
pub fn register_window_draw_device_ops(ops: &'static dyn WindowDrawDeviceOps) {
    let mut reg = window_draw_device_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !reg.iter().any(|o| std::ptr::eq(*o, ops)) {
        reg.push(ops);
    }
}

pub(crate) fn window_draw_device_ops(
    vm: &Vm,
    dev: ObjId,
) -> Option<&'static dyn WindowDrawDeviceOps> {
    let reg = window_draw_device_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.iter().copied().find(|ops| ops.matches(vm, dev))
}

/// Active input layer root selected by a plugin draw device, if any.
pub(crate) fn window_input_root(vm: &Vm, win: ObjId) -> Option<ObjId> {
    let dev = vm.native_state::<WindowState>(win).ok()?.draw_device?;
    let ops = window_draw_device_ops(vm, dev)?;
    ops.input_root(vm, win, dev)
}

/// Build a TJS event object (`{ type, target, source, ...fields }`).
pub fn make_event(
    vm: &mut Vm,
    event_type: &str,
    target: ObjId,
    fields: &[(&str, Value)],
) -> Value {
    let ev = tjs2::new_dictionary(vm);
    if let Value::Object(id) = ev {
        vm.put_prop(id, "type", Value::string(event_type));
        vm.put_prop(id, "target", Value::Object(target));
        vm.put_prop(id, "source", Value::Object(target));
        for (k, v) in fields {
            vm.put_prop(id, k, v.clone());
        }
    }
    ev
}

/// Create an event object and call `receiver.action(ev)`.
pub fn invoke_action(
    vm: &mut Vm,
    receiver: ObjId,
    event_type: &str,
    target: ObjId,
    fields: &[(&str, Value)],
) -> Result<Value, TjsThrow> {
    let ev = make_event(vm, event_type, target, fields);
    vm.invoke_member(receiver, "action", vec![ev])
}

fn mark_need_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.need_render = true;
        hb.dirty = true;
    }
}

fn window_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if !args.is_empty() && !args[0].is_void() {
        if let Some(pid) = args[0].as_object() {
            if vm.native_state::<WindowState>(pid).is_err() {
                return Err(TjsThrow::error("please specify a window"));
            }
        }
    }
    let dev = vm
        .new_native_instance(
            &BASIC_DRAW_DEVICE_CLASS,
            Box::new(BasicDrawDeviceState::default()),
        )
        .ok();
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.draw_device = dev;
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.windows.push(this);
        if hb.main_window.is_none() {
            hb.main_window = Some(this);
        }
        if hb.active_window.is_none() {
            hb.active_window = Some(this);
        }
    }
    mark_need_render(vm);
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Methods
// ---------------------------------------------------------------------------

fn window_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn window_add(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("too few arguments"));
    };
    // Reference `tTJSNI_Window::Add`: only registers the object in the
    // window's invalidation vector; it never modifies the layer tree.
    let st = vm.native_state_mut::<WindowState>(this)?;
    if !st.added.contains(&obj) {
        st.added.push(obj);
    }
    Ok(Value::Void)
}

fn window_remove(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("too few arguments"));
    };
    // Reference `tTJSNI_Window::Remove`: unregisters from the invalidation
    // vector only.
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.added.retain(|x| *x != obj);
    Ok(Value::Void)
}

fn window_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.width = w;
        st.height = h;
        st.inner_width = w;
        st.inner_height = h;
    }
    if let Some(hs) = host_handle(vm) {
        let mut hb = hs.borrow_mut();
        if hb.main_window == Some(this) {
            hb.screen_width = w;
            hb.screen_height = h;
            if w > 0 && h > 0 {
                hb.request_window_size = Some((w as u32, h as u32));
            }
        }
    }
    mark_need_render(vm);
    Ok(Value::Void)
}

fn window_set_inner_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.width = w;
        st.height = h;
        st.inner_width = w;
        st.inner_height = h;
    }
    if let Some(hs) = host_handle(vm) {
        let mut hb = hs.borrow_mut();
        if hb.main_window == Some(this) {
            hb.screen_width = w;
            hb.screen_height = h;
            if w > 0 && h > 0 {
                hb.request_window_size = Some((w as u32, h as u32));
            }
        }
    }
    mark_need_render(vm);
    Ok(Value::Void)
}

fn window_set_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let l = arg_i64(args, 0);
    let t = arg_i64(args, 1);
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.left = l;
    st.top = t;
    mark_need_render(vm);
    Ok(Value::Void)
}

fn window_set_layer_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let _ = vm.native_state::<WindowState>(this)?;
    Ok(Value::Void)
}

fn window_set_min_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.min_width = w;
    st.min_height = h;
    Ok(Value::Void)
}

fn window_set_max_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.max_width = w;
    st.max_height = h;
    Ok(Value::Void)
}

fn window_set_zoom(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let n = arg_i64(args, 0);
    let d = arg_i64(args, 1);
    if d <= 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.zoom_num = n;
    st.zoom_den = d;
    Ok(Value::Void)
}

fn window_update(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let primary = vm.native_state::<WindowState>(this)?.primary_layer;
    if let Some(pid) = primary {
        let _ = crate::classes::layer_methods::layer_update(vm, pid, &[]);
    }
    mark_need_render(vm);
    Ok(Value::Void)
}

fn window_units(vm: &Vm, id: ObjId) -> (i64, i64) {
    if let Ok(ws) = vm.native_state::<WindowState>(id) {
        let w = if ws.inner_width > 0 { ws.inner_width } else { ws.width.max(1) };
        let h = if ws.inner_height > 0 { ws.inner_height } else { ws.height.max(1) };
        return (w.max(1), h.max(1));
    }
    (640, 480)
}

fn window_usable(vm: &Vm, id: ObjId) -> bool {
    let Some(o) = vm.arena.get(id) else {
        return false;
    };
    if o.invalidated {
        return false;
    }
    vm.native_state::<WindowState>(id)
        .map(|ws| ws.visible)
        .unwrap_or(false)
}

/// `TVPWindow::BringToFront` — moves the previous active window aside and makes
/// this window the active one.
pub fn bring_to_front(vm: &mut Vm, this: ObjId) {
    let prev = host_handle(vm).and_then(|h| h.borrow().active_window);
    if prev == Some(this) {
        return;
    }
    if let Some(cur) = prev {
        if vm
            .arena
            .get(cur)
            .map(|o| !o.invalidated)
            .unwrap_or(false)
        {
            let (w, _) = window_units(vm, cur);
            if let Ok(st) = vm.native_state_mut::<WindowState>(cur) {
                st.left = w;
                st.top = 0;
            }
            let _ = crate::classes::layer_input::release_capture(vm, cur);
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.active_window = Some(this);
        hb.need_render = true;
    }
}

/// `TVPWindowHidden` — when the active window becomes hidden, fall back to the
/// last visible window in the list.
pub fn window_hidden(vm: &mut Vm, this: ObjId) {
    let (is_active, windows) = match host_handle(vm) {
        Some(h) => {
            let hb = h.borrow();
            (hb.active_window == Some(this), hb.windows.clone())
        }
        None => return,
    };
    if !is_active {
        return;
    }
    let mut next = None;
    for &w in windows.iter().rev() {
        if w != this && window_usable(vm, w) {
            next = Some(w);
            break;
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.active_window = next;
        hb.need_render = true;
    }
    if let Some(n) = next {
        if let Ok(st) = vm.native_state_mut::<WindowState>(n) {
            st.left = 0;
            st.top = 0;
        }
    }
}

fn unregister_window(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
        st.visible = false;
        st.closing = true;
    }
    let mut fallback = None;
    let mut reset = None;
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.windows.retain(|&x| x != this);
        let removing_main = hb.main_window == Some(this);
        if removing_main {
            hb.main_window = None;
        }
        let was_active = hb.active_window == Some(this);
        if was_active {
            let mut next = None;
            for &w in hb.windows.iter().rev() {
                if window_usable(vm, w) {
                    next = Some(w);
                    break;
                }
            }
            hb.active_window = next;
            fallback = next;
            if let Some(n) = next {
                reset = Some(n);
            }
        }
        if removing_main && hb.exit_on_window_close && !hb.terminating {
            hb.exit_requested = true;
            hb.close_requested = true;
        }
        hb.need_render = true;
    }
    let _ = fallback;
    if let Some(n) = reset {
        if let Ok(st) = vm.native_state_mut::<WindowState>(n) {
            st.left = 0;
            st.top = 0;
        }
    }
}

fn window_finalize(vm: &mut Vm, this: ObjId) {
    // Reference `tTJSNI_Window::Invalidate`: detach mouse hover/capture and
    // invalidate every object registered through Window.add() (layers and
    // arbitrary objects) while the window is still alive.
    let _ = crate::classes::layer_input::force_mouse_leave(vm, this);
    let _ = crate::classes::layer_input::release_capture(vm, this);
    let added = match vm.native_state::<WindowState>(this) {
        Ok(st) => st.added.clone(),
        Err(_) => Vec::new(),
    };
    for obj in added {
        if obj != this {
            let _ = vm.invalidate(Value::Object(obj));
        }
    }
    if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
        st.added.clear();
        st.root_layers.clear();
        st.primary_layer = None;
        st.focused_layer = None;
        st.capture_layer = None;
        st.modal_layers.clear();
    }
    unregister_window(vm, this);
}

fn close_modal_window(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.modal_result = 2;
        st.closing = true;
        st.visible = false;
    }
    window_hidden(vm, this);
    mark_need_render(vm);
    Ok(())
}

/// Native `Window.close()` path (`TVPWindow::Close`): run the close-query
/// event (`onCloseQuery`) and invalidate the window when allowed.
pub fn close_window_native(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    if vm
        .arena
        .get(this)
        .map(|o| o.invalidated)
        .unwrap_or(true)
    {
        return Ok(());
    }
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        if st.in_modal {
            return close_modal_window(vm, this);
        }
        if st.closing || st.program_closing {
            return Ok(());
        }
        st.closing = true;
        st.program_closing = true;
        st.close_query_result = None;
    }
    let mut run_result: Result<(), TjsThrow> = Ok(());
    if vm.has_member(this, "onCloseQuery").unwrap_or(false) {
        run_result = vm
            .invoke_member(this, "onCloseQuery", vec![Value::bool(true)])
            .map(|_| ());
    }
    if let Err(e) = run_result {
        if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
            st.program_closing = false;
            st.closing = false;
        }
        return Err(e);
    }
    let can_close = match vm.native_state::<WindowState>(this) {
        Ok(st) => st.close_query_result.unwrap_or(true),
        Err(_) => return Ok(()),
    };
    if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
        st.program_closing = false;
        st.closing = false;
    }
    if can_close {
        let _ = vm.invalidate(Value::Object(this))?;
    }
    Ok(())
}

/// Application termination (`TVPTerminateAsync` → window close query → exit).
pub fn initiate_termination(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.terminating = true;
        hb.close_requested = true;
        hb.exit_requested = true;
    }
    if let Some(h) = host_handle(vm) {
        let main = h.borrow().main_window;
        if let Some(win) = main {
            if vm
                .arena
                .get(win)
                .map(|o| !o.invalidated)
                .unwrap_or(false)
            {
                let _ = close_window_native(vm, win);
            }
        }
    }
}

fn window_close(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    close_window_native(vm, this)?;
    Ok(Value::Void)
}

fn window_bring_to_front(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let _ = vm.native_state::<WindowState>(this)?;
    bring_to_front(vm, this);
    Ok(Value::Void)
}

fn window_show_modal(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.modal = true;
        st.in_modal = true;
        st.modal_result = 0;
        st.visible = true;
        st.left = 0;
        st.top = 0;
    }
    bring_to_front(vm, this);
    mark_need_render(vm);
    let terminating = host_handle(vm)
        .map(|h| {
            let hb = h.borrow();
            hb.terminating || hb.exit_requested
        })
        .unwrap_or(false);
    if terminating {
        if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
            st.modal_result = 2;
        }
    } else {
        crate::main::input::begin_modal_os_input(vm);
        loop {
            let host = match host_handle(vm) {
                Some(h) => h,
                None => break,
            };
            crate::main::input::poll_os_modal_input(vm);
            let now = host.borrow().tick_ms();
            if let Err(e) = crate::classes::timer::poll_events(vm, now) {
                crate::main::boot::handle_script_error(vm, &host, e);
            }
            if let Err(e) = crate::classes::layer_core::poll_transitions(vm, now) {
                crate::main::boot::handle_script_error(vm, &host, e);
            }
            if let Err(e) = crate::classes::audio::poll_audio(vm, now) {
                crate::main::boot::handle_script_error(vm, &host, e);
            }
            if let Err(e) = crate::classes::video::poll_video(vm, now) {
                crate::main::boot::handle_script_error(vm, &host, e);
            }
            let need = host.borrow().need_render;
            if need {
                host.borrow_mut().need_render = false;
                // Present the active (modal) window letterboxed into the host
                // viewport so the frame size and input mapping stay consistent
                // with the embedding host's canvas (NimbusVN compositor model).
                let (w, h, px) = crate::classes::layer_core::render_viewport_frame(vm);
                crate::main::host::present_frame(vm, w, h, &px);
            }
            let (term, exit_req) = {
                let hb = host.borrow();
                (hb.terminating, hb.exit_requested)
            };
            if term || exit_req {
                if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
                    st.modal_result = 2;
                }
                break;
            }
            let active = crate::classes::layer_core::active_window_id(vm);
            let alive = match vm.native_state::<WindowState>(this) {
                Ok(st) => {
                    if active != Some(this) || st.modal_result != 0 {
                        break;
                    }
                    true
                }
                Err(_) => false,
            };
            if !alive {
                break;
            }
            crate::util::sleep_ms(8);
        }
        crate::main::input::end_modal_os_input(vm);
    }
    if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
        st.in_modal = false;
        st.modal = false;
    }
    mark_need_render(vm);
    Ok(Value::Void)
}

fn window_post_input_event(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let params = args.get(1).cloned().unwrap_or(Value::Void);
    let get_param = |vm: &mut Vm, key: &str| -> Option<Value> {
        if let Value::Object(pid) = params {
            vm.get_property(pid, key).ok().filter(|v| !v.is_void())
        } else {
            None
        }
    };
    match name.as_str() {
        "onKeyDown" => {
            let key = get_param(vm, "key").ok_or_else(|| {
                TjsThrow::error("specified event needs parameter 'key'")
            })?;
            let shift = get_param(vm, "shift").ok_or_else(|| {
                TjsThrow::error("specified event needs parameter 'shift'")
            })?;
            let k = tjs2::ops::to_integer(&key);
            let s = tjs2::ops::to_integer(&shift);
            // PostKeyDown → TVPWindow::OnKeyDown: window event, then layer.
            let _ = vm.call_method(
                Value::Object(this),
                "onKeyDown",
                vec![Value::Integer(k), Value::Integer(s)],
            )?;
            crate::classes::layer_input::fire_key_down(vm, this, k, s)?;
        }
        "onKeyUp" => {
            // 旧実装では onKeyUp の投递は空操作 (same as original)
        }
        "onKeyPress" => {
            let key = get_param(vm, "key").ok_or_else(|| {
                TjsThrow::error("specified event needs parameter 'key'")
            })?;
            let code = match &key {
                Value::String(s) => s.chars().next().map(|c| c as i64).unwrap_or(0),
                v => tjs2::ops::to_integer(v),
            };
            let use_mouse_key = vm
                .native_state::<WindowState>(this)
                .map(|ws| ws.use_mouse_key)
                .unwrap_or(false);
            if use_mouse_key && (code == 0x1b || code == 13 || code == 32) {
                return Ok(Value::Void);
            }
            let ch = char::from_u32(code as u32)
                .map(|c| c.to_string())
                .unwrap_or_default();
            // TVPWindow::OnKeyPress: window event, then layer.
            let _ = vm.call_method(
                Value::Object(this),
                "onKeyPress",
                vec![Value::string(ch)],
            )?;
            crate::classes::layer_input::fire_key_press(vm, this, code)?;
        }
        other => {
            return Err(TjsThrow::error(format!(
                "specified event name '{}' is unknown",
                other
            )))
        }
    }
    Ok(Value::Void)
}

fn window_on_close_query(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let can_close = args.first().map(tjs2::ops::truthy).unwrap_or(true);
    let mut standalone = false;
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.close_query_result = Some(can_close);
        if can_close && !st.program_closing && !st.in_modal && !st.closing {
            standalone = true;
        }
    }
    if standalone {
        let is_main = host_handle(vm)
            .map(|h| h.borrow().main_window == Some(this))
            .unwrap_or(false);
        if is_main {
            let _ = vm.invalidate(Value::Object(this))?;
        } else {
            let _ = win_set_visible(vm, this, Value::bool(false))?;
        }
    }
    Ok(Value::Void)
}

fn window_set_mask_region(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn window_find_full_screen_candidates(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn window_register_message_receiver(
    _vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    Ok(Value::Void)
}

fn window_get_touch_point(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let index = arg_i64(args, 0);
    let pts = vm.native_state::<WindowState>(this)?.touch_points.clone();
    if index < 0 || index as usize >= pts.len() {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let p = &pts[index as usize];
    let d = tjs2::new_dictionary(vm);
    if let Value::Object(id) = d {
        vm.put_prop(id, "startX", Value::Integer(p.start_x));
        vm.put_prop(id, "startY", Value::Integer(p.start_y));
        vm.put_prop(id, "x", Value::Integer(p.x));
        vm.put_prop(id, "y", Value::Integer(p.y));
        vm.put_prop(id, "ID", Value::Integer(p.id));
    }
    Ok(d)
}

fn window_get_touch_velocity(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let id = tjs2::ops::to_integer(&args[0]);
    let vel = vm
        .native_state::<WindowState>(this)?
        .touch_velocity
        .get_velocity(id);
    let ret = vel.is_some();
    let (x, y, speed) = vel.unwrap_or((0.0, 0.0, 0.0));
    vm.set_out_param(1, Value::Real(x as f64));
    vm.set_out_param(2, Value::Real(y as f64));
    vm.set_out_param(3, Value::Real(speed as f64));
    Ok(Value::Integer(if ret { 1 } else { 0 }))
}

fn window_get_mouse_velocity(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let vel = vm
        .native_state::<WindowState>(this)?
        .mouse_velocity
        .get_velocity();
    let ret = vel.is_some();
    let (x, y) = vel.unwrap_or((0.0, 0.0));
    let speed = x.hypot(y);
    vm.set_out_param(0, Value::Real(x as f64));
    vm.set_out_param(1, Value::Real(y as f64));
    vm.set_out_param(2, Value::Real(speed as f64));
    Ok(Value::Integer(if ret { 1 } else { 0 }))
}

fn window_reset_mouse_velocity(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.mouse_vel_x = 0.0;
    st.mouse_vel_y = 0.0;
    st.mouse_speed = 0.0;
    st.mouse_velocity.clear();
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Event methods (call window.action(ev))
// ---------------------------------------------------------------------------

fn win_event_dispatch(
    vm: &mut Vm,
    this: ObjId,
    event_type: &str,
    args: &[Value],
    names: &[&str],
) -> Result<Value, TjsThrow> {
    let mut fields: Vec<(&str, Value)> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        fields.push((*name, args.get(i).cloned().unwrap_or(Value::Void)));
    }
    invoke_action(vm, this, event_type, this, &fields)?;
    Ok(Value::Void)
}

fn win_on_resize(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onResize", args, &[])
}
fn win_on_mouse_enter(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMouseEnter", args, &[])
}
fn win_on_mouse_leave(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMouseLeave", args, &[])
}
fn win_on_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onClick", args, &["x", "y"])
}
fn win_on_double_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onDoubleClick", args, &["x", "y"])
}
fn win_on_mouse_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMouseDown", args, &["x", "y", "button", "shift"])
}
fn win_on_mouse_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMouseUp", args, &["x", "y", "button", "shift"])
}
fn win_on_mouse_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let tick = host_handle(vm)
        .map(|h| h.borrow().tick_ms())
        .unwrap_or(0);
    if let Ok(st) = vm.native_state_mut::<WindowState>(this) {
        st.last_mouse_x = arg_i64(args, 0) as f64;
        st.last_mouse_y = arg_i64(args, 1) as f64;
        st.last_mouse_time = tick;
    }
    win_event_dispatch(vm, this, "onMouseMove", args, &["x", "y", "shift"])
}
fn win_on_mouse_wheel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMouseWheel", args, &["shift", "delta", "x", "y"])
}
fn win_on_touch_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onTouchDown", args, &["x", "y", "cx", "cy", "id"])
}
fn win_on_touch_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onTouchUp", args, &["x", "y", "cx", "cy", "id"])
}
fn win_on_touch_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onTouchMove", args, &["x", "y", "cx", "cy", "id"])
}
fn win_on_touch_scaling(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onTouchScaling", args, &["startdistance", "currentdistance", "cx", "cy", "flag"])
}
fn win_on_touch_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onTouchRotate", args, &["startangle", "currentangle", "distance", "cx", "cy", "flag"])
}
fn win_on_multi_touch(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onMultiTouch", args, &[])
}
fn win_on_key_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onKeyDown", args, &["key", "shift"])
}
fn win_on_key_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onKeyUp", args, &["key", "shift"])
}
fn win_on_key_press(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onKeyPress", args, &["key"])
}
fn win_on_file_drop(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onFileDrop", args, &["files"])
}
fn win_on_close_query_event(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    window_on_close_query(vm, this, _args)
}
fn win_on_popup_hide(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(vm, this, "onPopupHide", args, &[])
}
fn win_on_activate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<WindowState>(this).ok().map(|s| s.active = true);
    win_event_dispatch(vm, this, "onActivate", args, &[])
}
fn win_on_deactivate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<WindowState>(this).ok().map(|s| s.active = false);
    win_event_dispatch(vm, this, "onDeactivate", args, &[])
}
fn win_on_display_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    win_event_dispatch(
        vm,
        this,
        "onDisplayRotate",
        args,
        &["orientation", "angle", "bpp", "width", "height"],
    )
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

macro_rules! win_i64_prop {
    ($g:ident, $s:ident, $f:ident) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer(vm.native_state::<WindowState>(this)?.$f))
        }
        fn $s(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let v = tjs2::ops::to_integer(&val);
            vm.native_state_mut::<WindowState>(this)?.$f = v;
            Ok(())
        }
    };
}

fn win_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WindowState>(this)?.width))
}
fn win_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&val).max(0);
    let h = vm.native_state::<WindowState>(this)?.inner_height;
    window_set_size(vm, this, &[Value::Integer(w), Value::Integer(h)]).map(|_| ())
}
fn win_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WindowState>(this)?.height))
}
fn win_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&val).max(0);
    let w = vm.native_state::<WindowState>(this)?.inner_width;
    window_set_size(vm, this, &[Value::Integer(w), Value::Integer(h)]).map(|_| ())
}
win_i64_prop!(win_get_min_width, win_set_min_width, min_width);
win_i64_prop!(win_get_min_height, win_set_min_height, min_height);
win_i64_prop!(win_get_max_width, win_set_max_width, max_width);
win_i64_prop!(win_get_max_height, win_set_max_height, max_height);
win_i64_prop!(win_get_left, win_set_left, left);
win_i64_prop!(win_get_top, win_set_top, top);
fn win_get_layer_left(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn win_set_layer_left(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn win_get_layer_top(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn win_set_layer_top(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
win_i64_prop!(win_get_border_style, win_set_border_style, border_style);
win_i64_prop!(win_get_zoom_num, win_set_zoom_num, zoom_num);
win_i64_prop!(win_get_zoom_den, win_set_zoom_den, zoom_den);
win_i64_prop!(win_get_ime_mode, win_set_ime_mode, ime_mode);
win_i64_prop!(win_get_mouse_cursor_state, win_set_mouse_cursor_state, mouse_cursor_state);
win_i64_prop!(win_get_hint_delay, win_set_hint_delay, hint_delay);
win_i64_prop!(win_get_display_orientation, win_set_display_orientation, display_orientation);
win_i64_prop!(win_get_display_rotate, win_set_display_rotate, display_rotate);

fn win_get_inner_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WindowState>(this)?.inner_width))
}
fn win_set_inner_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&val).max(0);
    let h = vm.native_state::<WindowState>(this)?.inner_height;
    window_set_inner_size(vm, this, &[Value::Integer(w), Value::Integer(h)]).map(|_| ())
}
fn win_get_inner_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WindowState>(this)?.inner_height))
}
fn win_set_inner_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&val).max(0);
    let w = vm.native_state::<WindowState>(this)?.inner_width;
    window_set_inner_size(vm, this, &[Value::Integer(w), Value::Integer(h)]).map(|_| ())
}

fn win_get_caption(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<WindowState>(this)?.caption.clone()))
}
fn win_set_caption(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    {
        let st = vm.native_state_mut::<WindowState>(this)?;
        st.caption = s.clone();
        st.title_override = Some(s.clone());
    }
    if let Some(h) = host_handle(vm) {
        let main = h.borrow().main_window;
        if main == Some(this) {
            h.borrow_mut().title = s;
        }
    }
    mark_need_render(vm);
    Ok(())
}
fn win_get_visible(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.visible))
}
fn win_set_visible(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::truthy(&val);
    vm.native_state_mut::<WindowState>(this)?.visible = v;
    if v {
        bring_to_front(vm, this);
    } else {
        window_hidden(vm, this);
    }
    mark_need_render(vm);
    Ok(())
}
fn win_get_inner_sunken(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.inner_sunken))
}
fn win_set_inner_sunken(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.inner_sunken = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_show_scroll_bars(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.show_scroll_bars))
}
fn win_set_show_scroll_bars(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.show_scroll_bars = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_focusable(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.focusable))
}
fn win_set_focusable(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.focusable = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_stay_on_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.stay_on_top))
}
fn win_set_stay_on_top(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.stay_on_top = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_use_mouse_key(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.use_mouse_key))
}
fn win_set_use_mouse_key(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let tick = host_handle(vm)
        .map(|h| h.borrow().tick_ms() as u64)
        .unwrap_or(0);
    let st = vm.native_state_mut::<WindowState>(this)?;
    st.use_mouse_key = b;
    if b {
        st.mouse_left_emulated_pushed = false;
        st.mouse_right_emulated_pushed = false;
    } else {
        if st.mouse_left_emulated_pushed {
            st.mouse_left_emulated_pushed = false;
            let (x, y) = (st.last_mouse_x as f32, st.last_mouse_y as f32);
            st.mouse_velocity.add_movement(tick, x, y);
        }
        if st.mouse_right_emulated_pushed {
            st.mouse_right_emulated_pushed = false;
            let (x, y) = (st.last_mouse_x as f32, st.last_mouse_y as f32);
            st.mouse_velocity.add_movement(tick, x, y);
        }
    }
    Ok(())
}
fn win_get_trap_key(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.trap_key))
}
fn win_set_trap_key(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.trap_key = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_full_screen(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.full_screen))
}
fn win_set_full_screen(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::truthy(&val);
    let prev = {
        let st = vm.native_state_mut::<WindowState>(this)?;
        let prev = st.full_screen;
        st.full_screen = v;
        prev
    };
    if let Some(h) = host_handle(vm) {
        let is_main = h.borrow().main_window == Some(this);
        h.borrow_mut().need_render = true;
        if is_main && prev != v {
            h.borrow_mut().request_fullscreen = Some(v);
            if vm.has_member(this, "onResize").unwrap_or(false) {
                let _ = vm.invoke_member(this, "onResize", Vec::new());
            }
        }
    }
    Ok(())
}
fn win_get_wait_vsync(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.wait_vsync))
}
fn win_set_wait_vsync(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.wait_vsync = tjs2::ops::truthy(&val);
    Ok(())
}
fn win_get_maximized(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.maximized))
}
fn win_set_maximized(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn win_get_minimized(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WindowState>(this)?.minimized))
}
fn win_set_minimized(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn win_get_lto(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn win_get_hwnd(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn win_get_touch_scale_threshold(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<WindowState>(this)?.touch_scale_threshold))
}
fn win_set_touch_scale_threshold(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.touch_scale_threshold = tjs2::ops::to_real(&val);
    Ok(())
}
fn win_get_touch_rotate_threshold(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<WindowState>(this)?.touch_rotate_threshold))
}
fn win_set_touch_rotate_threshold(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WindowState>(this)?.touch_rotate_threshold = tjs2::ops::to_real(&val);
    Ok(())
}
fn win_get_touch_point_count(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let n = vm.native_state::<WindowState>(this)?.touch_points.len() as i64;
    Ok(Value::Integer(n))
}
fn win_get_enable_touch(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    // Reference `tTVPWindow::GetEnableTouch` always returns false on desktop.
    Ok(Value::bool(false))
}
fn win_set_enable_touch(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    // Reference `tTVPWindow::SetEnableTouch` is a no-op.
    Ok(())
}

fn win_get_focused_layer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<WindowState>(this)?.focused_layer {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Null),
    }
}
fn win_set_focused_layer(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let to = match &val {
        Value::Void | Value::Null => None,
        _ => {
            let id = val
                .as_object()
                .ok_or_else(|| TjsThrow::error("please specify a layer"))?;
            if vm.native_state::<LayerState>(id).is_err() {
                return Err(TjsThrow::error("please specify a layer"));
            }
            Some(id)
        }
    };
    let _ = crate::classes::layer_core::set_focus_to(vm, this, to, true)?;
    Ok(())
}
fn win_get_primary_layer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<WindowState>(this)?.primary_layer {
        Some(id) => Ok(Value::Object(id)),
        None => Err(TjsThrow::error("window has no primary layer")),
    }
}

fn win_get_main_window(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mw = h.borrow().main_window;
    Ok(match mw {
        Some(id) if vm.arena.get(id).is_some() => Value::Object(id),
        _ => Value::Void,
    })
}

fn win_get_basic_draw_device(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let id = vm.create_native_class_object(&BASIC_DRAW_DEVICE_CLASS)?;
    Ok(Value::Object(id))
}

fn win_get_draw_device(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<WindowState>(this)?.draw_device {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}
fn win_set_draw_device(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let id = if val.is_void() || val.is_null() { None } else { val.as_object() };
    if let Some(d) = id {
        let basic = vm.native_state::<BasicDrawDeviceState>(d).is_ok();
        if !basic && window_draw_device_ops(vm, d).is_none() {
            return Err(TjsThrow::error("invalid draw device"));
        }
    }
    let old = vm.native_state::<WindowState>(this)?.draw_device;
    if let Some(old) = old {
        if Some(old) != id {
            if let Some(ops) = window_draw_device_ops(vm, old) {
                ops.attach_window(vm, old, this, false);
            }
        }
    }
    if let Some(d) = id {
        if let Some(ops) = window_draw_device_ops(vm, d) {
            ops.attach_window(vm, d, this, true);
        }
    }
    vm.native_state_mut::<WindowState>(this)?.draw_device = id;
    Ok(())
}

fn win_get_menu(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let existing = vm.native_state::<WindowState>(this)?.menu;
    if let Some(id) = existing {
        if vm.arena.get(id).is_some() {
            return Ok(Value::Object(id));
        }
    }
    let menu = crate::classes::menu::new_menu_item(vm, this, true)?;
    vm.native_state_mut::<WindowState>(this)?.menu = Some(menu);
    Ok(Value::Object(menu))
}

// ---------------------------------------------------------------------------
// Window class
// ---------------------------------------------------------------------------

native_class! {
    class WindowImpl: WINDOW_CLASS {
        name: "Window";
        state: WindowState;
        construct: window_construct;
        finalize: window_finalize;
        members: {
            (method "finalize" => window_noop),
            (method "close" => window_close),
            (method "beginMove" => window_noop),
            (method "bringToFront" => window_bring_to_front),
            (method "update" => window_update),
            (method "showModal" => window_show_modal),
            (method "setMaskRegion" => window_set_mask_region),
            (method "removeMaskRegion" => window_set_mask_region),
            (method "add" => window_add),
            (method "remove" => window_remove),
            (method "setSize" => window_set_size),
            (method "setMinSize" => window_set_min_size),
            (method "setMaxSize" => window_set_max_size),
            (method "setPos" => window_set_pos),
            (method "setPosition" => window_set_pos),
            (method "setLayerPos" => window_set_layer_pos),
            (method "setInnerSize" => window_set_inner_size),
            (method "setZoom" => window_set_zoom),
            (method "hideMouseCursor" => window_noop),
            (method "postInputEvent" => window_post_input_event),
            (method "findFullScreenCandidates" => window_find_full_screen_candidates),
            (method "registerMessageReceiver" => window_register_message_receiver),
            (method "getTouchPoint" => window_get_touch_point),
            (method "getTouchVelocity" => window_get_touch_velocity),
            (method "getMouseVelocity" => window_get_mouse_velocity),
            (method "resetMouseVelocity" => window_reset_mouse_velocity),
            (method "onResize" => win_on_resize),
            (method "onMouseEnter" => win_on_mouse_enter),
            (method "onMouseLeave" => win_on_mouse_leave),
            (method "onClick" => win_on_click),
            (method "onDoubleClick" => win_on_double_click),
            (method "onMouseDown" => win_on_mouse_down),
            (method "onMouseUp" => win_on_mouse_up),
            (method "onMouseMove" => win_on_mouse_move),
            (method "onMouseWheel" => win_on_mouse_wheel),
            (method "onTouchDown" => win_on_touch_down),
            (method "onTouchUp" => win_on_touch_up),
            (method "onTouchMove" => win_on_touch_move),
            (method "onTouchScaling" => win_on_touch_scaling),
            (method "onTouchRotate" => win_on_touch_rotate),
            (method "onMultiTouch" => win_on_multi_touch),
            (method "onKeyDown" => win_on_key_down),
            (method "onKeyUp" => win_on_key_up),
            (method "onKeyPress" => win_on_key_press),
            (method "onFileDrop" => win_on_file_drop),
            (method "onCloseQuery" => win_on_close_query_event),
            (method "onPopupHide" => win_on_popup_hide),
            (method "onActivate" => win_on_activate),
            (method "onDeactivate" => win_on_deactivate),
            (method "onDisplayRotate" => win_on_display_rotate),
            (getter "visible" => win_get_visible),
            (setter "visible" => win_set_visible),
            (getter "caption" => win_get_caption),
            (setter "caption" => win_set_caption),
            (getter "width" => win_get_width),
            (setter "width" => win_set_width),
            (getter "height" => win_get_height),
            (setter "height" => win_set_height),
            (getter "minWidth" => win_get_min_width),
            (setter "minWidth" => win_set_min_width),
            (getter "minHeight" => win_get_min_height),
            (setter "minHeight" => win_set_min_height),
            (getter "maxWidth" => win_get_max_width),
            (setter "maxWidth" => win_set_max_width),
            (getter "maxHeight" => win_get_max_height),
            (setter "maxHeight" => win_set_max_height),
            (getter "left" => win_get_left),
            (setter "left" => win_set_left),
            (getter "top" => win_get_top),
            (setter "top" => win_set_top),
            (getter "focusable" => win_get_focusable),
            (setter "focusable" => win_set_focusable),
            (getter "layerLeft" => win_get_layer_left),
            (setter "layerLeft" => win_set_layer_left),
            (getter "layerTop" => win_get_layer_top),
            (setter "layerTop" => win_set_layer_top),
            (getter "innerSunken" => win_get_inner_sunken),
            (setter "innerSunken" => win_set_inner_sunken),
            (getter "innerWidth" => win_get_inner_width),
            (setter "innerWidth" => win_set_inner_width),
            (getter "innerHeight" => win_get_inner_height),
            (setter "innerHeight" => win_set_inner_height),
            (getter "zoomNumer" => win_get_zoom_num),
            (setter "zoomNumer" => win_set_zoom_num),
            (getter "zoomDenom" => win_get_zoom_den),
            (setter "zoomDenom" => win_set_zoom_den),
            (getter "borderStyle" => win_get_border_style),
            (setter "borderStyle" => win_set_border_style),
            (getter "stayOnTop" => win_get_stay_on_top),
            (setter "stayOnTop" => win_set_stay_on_top),
            (getter "showScrollBars" => win_get_show_scroll_bars),
            (setter "showScrollBars" => win_set_show_scroll_bars),
            (getter "useMouseKey" => win_get_use_mouse_key),
            (setter "useMouseKey" => win_set_use_mouse_key),
            (getter "trapKey" => win_get_trap_key),
            (setter "trapKey" => win_set_trap_key),
            (getter "imeMode" => win_get_ime_mode),
            (setter "imeMode" => win_set_ime_mode),
            (getter "mouseCursorState" => win_get_mouse_cursor_state),
            (setter "mouseCursorState" => win_set_mouse_cursor_state),
            (getter "fullScreen" => win_get_full_screen),
            (setter "fullScreen" => win_set_full_screen),
            (getter "mainWindow" => win_get_main_window),
            (getter "focusedLayer" => win_get_focused_layer),
            (setter "focusedLayer" => win_set_focused_layer),
            (getter "primaryLayer" => win_get_primary_layer),
            (getter "waitVSync" => win_get_wait_vsync),
            (setter "waitVSync" => win_set_wait_vsync),
            (getter "layerTreeOwnerInterface" => win_get_lto),
            (getter "maximized" => win_get_maximized),
            (setter "maximized" => win_set_maximized),
            (getter "minimized" => win_get_minimized),
            (setter "minimized" => win_set_minimized),
            (getter "HWND" => win_get_hwnd),
            (getter "drawDevice" => win_get_draw_device),
            (setter "drawDevice" => win_set_draw_device),
            (getter "menu" => win_get_menu),
            (getter "touchScaleThreshold" => win_get_touch_scale_threshold),
            (setter "touchScaleThreshold" => win_set_touch_scale_threshold),
            (getter "touchRotateThreshold" => win_get_touch_rotate_threshold),
            (setter "touchRotateThreshold" => win_set_touch_rotate_threshold),
            (getter "touchPointCount" => win_get_touch_point_count),
            (getter "hintDelay" => win_get_hint_delay),
            (setter "hintDelay" => win_set_hint_delay),
            (getter "enableTouch" => win_get_enable_touch),
            (setter "enableTouch" => win_set_enable_touch),
            (getter "displayOrientation" => win_get_display_orientation),
            (setter "displayOrientation" => win_set_display_orientation),
            (getter "displayRotate" => win_get_display_rotate),
            (setter "displayRotate" => win_set_display_rotate),
            (getter "BasicDrawDevice" => win_get_basic_draw_device),
            (getter "PassThroughDrawDevice" => win_get_basic_draw_device),
        }
    }
}

// ---------------------------------------------------------------------------
// BasicDrawDevice
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct BasicDrawDeviceState {
    pub preferred_drawer: i64,
    pub drawer: i64,
}

impl Default for BasicDrawDeviceState {
    fn default() -> Self {
        BasicDrawDeviceState {
            preferred_drawer: 0,
            drawer: 2, // dtDBGDI
        }
    }
}

fn bdd_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn bdd_get_interface(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn bdd_const<const N: i64>(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(N))
}
fn bdd_get_preferred(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<BasicDrawDeviceState>(this)?.preferred_drawer))
}
fn bdd_set_preferred(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<BasicDrawDeviceState>(this)?;
    st.preferred_drawer = v;
    if v != 0 {
        st.drawer = v;
    }
    Ok(())
}
fn bdd_get_drawer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<BasicDrawDeviceState>(this)?.drawer))
}

native_class! {
    class BasicDrawDeviceImpl: BASIC_DRAW_DEVICE_CLASS {
        name: "BasicDrawDevice";
        state: BasicDrawDeviceState;
        construct: bdd_noop;
        members: {
            (method "finalize" => bdd_noop),
            (method "recreate" => bdd_noop),
            (getter "interface" => bdd_get_interface),
            (getter "dtNone" => bdd_const::<0>),
            (getter "dtDrawDib" => bdd_const::<1>),
            (getter "dtDBGDI" => bdd_const::<2>),
            (getter "dtDBDD" => bdd_const::<3>),
            (getter "dtDBD3D" => bdd_const::<4>),
            (getter "preferredDrawer" => bdd_get_preferred),
            (setter "preferredDrawer" => bdd_set_preferred),
            (getter "drawer" => bdd_get_drawer),
        }
    }
}
