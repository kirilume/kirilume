//! Layer state, hit testing, focus / modal management, compositing and
//! transition state machine.

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::classes::window::WindowState;
use crate::main::host::host_handle;
use crate::main::plugin::TransitionHandlerSlot;
use crate::render;

fn debug_render_enabled() -> bool {
    false
}

fn debug_render2_enabled() -> bool {
    false
}

fn trace_order_enabled() -> bool {
    false
}

#[derive(Clone)]
pub struct LayerTransition {
    pub method: String,
    pub src: ObjId,
    pub with_children: bool,
    pub start_tick: i64,
    pub time_ms: i64,
    pub phase: i64,
    pub phase_max: i64,
    pub elapsed_ms: i64,
    pub exchange: bool,
    pub handler: Option<TransitionHandlerSlot>,
    pub dest_obj: ObjId,
    pub src_obj: Option<ObjId>,
    pub tick_callback: Option<Value>,
    pub self_update: bool,
    pub active: bool,
}

#[derive(Clone)]
pub struct LayerState {
    pub owner: Option<ObjId>,
    pub window: Option<ObjId>,
    pub parent: Option<ObjId>,
    pub children: Vec<ObjId>,
    pub action_owner: Option<ObjId>,
    pub left: i64,
    pub top: i64,
    pub width: i64,
    pub height: i64,
    pub image_left: i64,
    pub image_top: i64,
    pub image_width: i64,
    pub image_height: i64,
    pub pixels: Vec<u8>,
    pub visible: bool,
    pub opacity: i64,
    pub layer_type: i64,
    pub face: i64,
    pub hold_alpha: bool,
    pub name: String,
    pub clip_left: i64,
    pub clip_top: i64,
    pub clip_width: i64,
    pub clip_height: i64,
    pub clip_enabled: bool,
    pub hit_type: i64,
    pub hit_threshold: i64,
    pub cursor: i64,
    pub cursor_default: i64,
    pub cursor_x_work: i64,
    pub hint: String,
    pub show_parent_hint: bool,
    pub ignore_hint_sensing: bool,
    pub focusable: bool,
    pub join_focus_chain: bool,
    pub focused: bool,
    pub enabled: bool,
    pub enabled_work: bool,
    pub focus_work_layer: Option<ObjId>,
    pub font_obj: Option<ObjId>,
    pub absolute_order_mode: bool,
    pub absolute_order_index: i64,
    pub is_primary: bool,
    pub last_mouse_x: i64,
    pub last_mouse_y: i64,
    pub cancel_drag: bool,
    pub image_modified: bool,
    /// Monotonic counter bumped whenever the bitmap pixels change; used by
    /// GPU layer texture caches to invalidate without content hashing.
    pub pixel_version: u64,
    pub province: Vec<u8>,
    pub province_w: i64,
    pub province_h: i64,
    pub has_province: bool,
    pub code: i64,
    pub neutral_color: i64,
    pub hit_test_work: bool,
    pub transition_active: bool,
    pub attention_left: i64,
    pub attention_top: i64,
    pub use_attention: bool,
    pub ime_mode: i64,
    pub call_on_paint: bool,
    pub cached: bool,
    pub show_parent_hint_set: bool,
    pub transition: Option<LayerTransition>,
    pub touch_capture: Vec<u32>,
    pub movie: Option<crate::classes::layer_movie::LayerMovieState>,
}

impl Default for LayerState {
    fn default() -> Self {
        LayerState {
            owner: None,
            window: None,
            parent: None,
            children: Vec::new(),
            action_owner: None,
            left: 0,
            top: 0,
            width: 32,
            height: 32,
            image_left: 0,
            image_top: 0,
            image_width: 32,
            image_height: 32,
            pixels: vec![0u8; 32 * 32 * 4],
            visible: false,
            opacity: 255,
            layer_type: 2,
            face: 128,
            hold_alpha: false,
            name: String::new(),
            clip_left: 0,
            clip_top: 0,
            clip_width: 0,
            clip_height: 0,
            clip_enabled: false,
            hit_type: 0,
            hit_threshold: 16,
            cursor: 0,
            cursor_default: 0,
            cursor_x_work: 0,
            hint: String::new(),
            show_parent_hint: true,
            ignore_hint_sensing: false,
            focusable: false,
            join_focus_chain: true,
            focused: false,
            enabled: true,
            enabled_work: true,
            focus_work_layer: None,
            font_obj: None,
            absolute_order_mode: false,
            absolute_order_index: 0,
            is_primary: false,
            last_mouse_x: 0,
            last_mouse_y: 0,
            cancel_drag: false,
            image_modified: false,
            pixel_version: 1,
            province: Vec::new(),
            province_w: 0,
            province_h: 0,
            has_province: false,
            code: 0,
            neutral_color: 0,
            hit_test_work: true,
            transition_active: false,
            attention_left: 0,
            attention_top: 0,
            use_attention: false,
            ime_mode: 0,
            call_on_paint: false,
            cached: false,
            show_parent_hint_set: false,
            transition: None,
            touch_capture: Vec::new(),
            movie: None,
        }
    }
}

impl LayerState {
    /// Mark the layer bitmap as modified (script-visible imageModified flag +
    /// internal version bump for GPU caches).
    pub fn touch_image(&mut self) {
        self.image_modified = true;
        self.pixel_version = self.pixel_version.wrapping_add(1);
    }

    pub fn resize_image(&mut self, w: i64, h: i64) {
        let nw = w.max(0);
        let nh = h.max(0);
        if nw == self.image_width
            && nh == self.image_height
            && self.pixels.len() == (nw * nh * 4) as usize
        {
            return;
        }
        let mut np = vec![0u8; (nw * nh * 4) as usize];
        let cw = nw.min(self.image_width.max(0));
        let ch = nh.min(self.image_height.max(0));
        let old_w = self.image_width.max(0);
        if cw > 0 && ch > 0 && !self.pixels.is_empty() {
            for y in 0..ch {
                let osrc = (y * old_w) as usize * 4;
                let odst = (y * nw) as usize * 4;
                let n = cw as usize * 4;
                if osrc + n <= self.pixels.len() && odst + n <= np.len() {
                    np[odst..odst + n].copy_from_slice(&self.pixels[osrc..osrc + n]);
                }
            }
        }
        self.pixels = np;
        self.image_width = nw;
        self.image_height = nh;
        self.pixel_version = self.pixel_version.wrapping_add(1);
        self.clip_enabled = false;
        self.clip_left = 0;
        self.clip_top = 0;
        self.clip_width = 0;
        self.clip_height = 0;
        if self.has_province {
            if self.province_w != nw || self.province_h != nh {
                let mut pv = vec![0u8; (nw * nh) as usize];
                let pcw = nw.min(self.province_w.max(0));
                let pch = nh.min(self.province_h.max(0));
                let old_pw = self.province_w.max(0);
                if pcw > 0 && pch > 0 && !self.province.is_empty() {
                    for y in 0..pch {
                        let os = (y * old_pw) as usize;
                        let od = (y * nw) as usize;
                        let n = pcw as usize;
                        if os + n <= self.province.len() && od + n <= pv.len() {
                            pv[od..od + n].copy_from_slice(&self.province[os..os + n]);
                        }
                    }
                }
                self.province = pv;
                self.province_w = nw;
                self.province_h = nh;
            }
        }
    }

    /// `InternalSetImageSize` semantics.
    pub fn apply_image_size(&mut self, w: i64, h: i64) {
        let w = w.max(0);
        let h = h.max(0);
        if w < self.width {
            self.image_left = 0;
            self.width = w;
        }
        if w + self.image_left < self.width {
            self.image_left = self.width - w;
        }
        if h < self.height {
            self.image_top = 0;
            self.height = h;
        }
        if h + self.image_top < self.height {
            self.image_top = self.height - h;
        }
        self.resize_image(w, h);
    }

    pub fn apply_set_size(&mut self, w: i64, h: i64) {
        self.width = w.max(0);
        self.height = h.max(0);
        // Reference ImageLayerSizeChanged returns immediately for layers
        // without a MainImage (container / binder layers).
        if self.image_width <= 0 || self.image_height <= 0 {
            return;
        }
        let nw = self.image_width.max(self.width);
        let nh = self.image_height.max(self.height);
        if nw != self.image_width || nh != self.image_height {
            self.resize_image(nw, nh);
        }
        if self.image_width + self.image_left < self.width {
            self.image_left = self.width - self.image_width;
        }
        if self.image_height + self.image_top < self.height {
            self.image_top = self.height - self.image_height;
        }
    }

    pub fn apply_bounds(&mut self, l: i64, t: i64, w: i64, h: i64) {
        self.left = l;
        self.top = t;
        self.apply_set_size(w, h);
    }

    pub fn clip_bounds(&self) -> (i64, i64, i64, i64) {
        let iw = self.image_width.max(0);
        let ih = self.image_height.max(0);
        if self.clip_enabled {
            let l = self.clip_left.max(0).min(iw);
            let t = self.clip_top.max(0).min(ih);
            let r = (self.clip_left + self.clip_width).min(iw).max(l);
            let b = (self.clip_top + self.clip_height).min(ih).max(t);
            (l, t, r, b)
        } else {
            (0, 0, iw, ih)
        }
    }

    /// Reference `tTJSNI_BaseLayer::SetClip`: normalize and clamp the clip
    /// rectangle against the current image size.
    pub fn set_clip_rect(&mut self, left: i64, top: i64, width: i64, height: i64) {
        let iw = self.image_width.max(0);
        let ih = self.image_height.max(0);
        let l = left.max(0);
        let t = top.max(0);
        let r = (left + width).min(iw).max(l);
        let b = (top + height).min(ih).max(t);
        self.clip_left = l;
        self.clip_top = t;
        self.clip_width = r - l;
        self.clip_height = b - t;
        self.clip_enabled = true;
    }

    pub fn reset_clip(&mut self) {
        self.clip_enabled = false;
        self.clip_left = 0;
        self.clip_top = 0;
        self.clip_width = 0;
        self.clip_height = 0;
    }

    pub fn pixel_size(&self) -> (i64, i64) {
        let w = if self.image_width > 0 {
            self.image_width
        } else {
            self.width
        };
        let h = if self.image_height > 0 {
            self.image_height
        } else {
            self.height
        };
        (w.max(0), h.max(0))
    }
}

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn gc_push_opt(id: Option<ObjId>, out: &mut Vec<ObjId>) {
    if let Some(id) = id {
        out.push(id);
    }
}

pub(crate) fn layer_gc_state(st: &LayerState, out: &mut Vec<ObjId>) {
    gc_push_opt(st.owner, out);
    gc_push_opt(st.window, out);
    // Parent/children links are raw ownership links in the reference engine
    // (`tTJSNI_BaseLayer::Children` stores non-owning pointers), not script
    // references: a layer stays alive only while script keeps its object.
    // E.g. Cuffs' `CreateSprCover()` replaces the global `SPR_COVER`: the old
    // Sprite drops to refcount 0 and its finalizer detaches it from
    // `win.baseLayer`. Tracing the tree here would keep that stale white cover
    // above every later scene.
    gc_push_opt(st.action_owner, out);
    gc_push_opt(st.focus_work_layer, out);
    gc_push_opt(st.font_obj, out);
    if let Some(tr) = &st.transition {
        out.push(tr.src);
        out.push(tr.dest_obj);
        gc_push_opt(tr.src_obj, out);
        if let Some(v) = &tr.tick_callback {
            if let Value::Object(id) = v {
                out.push(*id);
            }
        }
    }
}

impl tjs2::NativeState for LayerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        layer_gc_state(self, out);
    }
}

pub fn layer_state<'a>(vm: &'a Vm, id: ObjId) -> Option<&'a LayerState> {
    vm.native_state::<LayerState>(id).ok()
}

pub fn ordered_children(vm: &Vm, id: ObjId) -> Vec<ObjId> {
    let Ok(st) = vm.native_state::<LayerState>(id) else {
        return Vec::new();
    };
    st.children.clone()
}

/// Attach a new child at the end of the parent list (AddChild), assigning an
/// absolute order index when the parent is in absolute order mode.
pub fn add_child_end(vm: &mut Vm, parent: ObjId, child: ObjId) {
    let (mode, prev_last_abs, new_len) = {
        let Ok(pst) = vm.native_state::<LayerState>(parent) else {
            return;
        };
        let prev = pst.children.last().and_then(|l| {
            vm.native_state::<LayerState>(*l)
                .ok()
                .map(|s| s.absolute_order_index)
        });
        (pst.absolute_order_mode, prev, pst.children.len() + 1)
    };
    if let Ok(pst) = vm.native_state_mut::<LayerState>(parent) {
        pst.children.push(child);
    }
    if mode {
        if new_len >= 2 {
            if let Some(la) = prev_last_abs {
                if let Ok(cs) = vm.native_state_mut::<LayerState>(child) {
                    cs.absolute_order_index = la + 1;
                }
            }
        }
    }
}

pub fn abs_origin(vm: &Vm, id: ObjId) -> (i64, i64) {
    let mut x = 0i64;
    let mut y = 0i64;
    let mut cur = id;
    for _ in 0..64 {
        let Ok(st) = vm.native_state::<LayerState>(cur) else {
            break;
        };
        if st.is_primary {
            break;
        }
        x += st.left;
        y += st.top;
        match st.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    (x, y)
}

pub fn to_layer_coords(vm: &Vm, layer: ObjId, x: i64, y: i64) -> (i64, i64) {
    let (ox, oy) = abs_origin(vm, layer);
    (x - ox, y - oy)
}

pub fn is_descendant_or_self(vm: &Vm, node: ObjId, root: ObjId) -> bool {
    let mut cur = node;
    for _ in 0..64 {
        if cur == root {
            return true;
        }
        match vm.native_state::<LayerState>(cur).ok().and_then(|s| s.parent) {
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

pub fn node_visible(vm: &Vm, id: ObjId) -> bool {
    let mut cur = id;
    for _ in 0..64 {
        let Ok(st) = vm.native_state::<LayerState>(cur) else {
            return false;
        };
        if !st.visible {
            return false;
        }
        match st.parent {
            Some(p) => cur = p,
            None => return true,
        }
    }
    true
}

/// True when `id` or any ancestor layer has an active transition. GPU layer
/// compositing renders transitioning subtrees on the CPU via
/// `render_cache_raw`, which reads `LayerState::pixels`.
pub fn layer_or_ancestor_transition_active(vm: &Vm, id: ObjId) -> bool {
    let mut cur = Some(id);
    let mut depth = 0;
    while let Some(c) = cur {
        if depth >= 64 {
            break;
        }
        depth += 1;
        let Ok(st) = vm.native_state::<LayerState>(c) else {
            break;
        };
        if st.transition.as_ref().map(|t| t.active).unwrap_or(false) {
            return true;
        }
        cur = st.parent;
    }
    false
}

/// True when `id` belongs to the active window's layer tree.
pub fn layer_in_active_window(vm: &Vm, id: ObjId) -> bool {
    let Some(win) = active_window_id(vm) else {
        return false;
    };
    window_root_layers(vm, win)
        .into_iter()
        .any(|r| is_descendant_or_self(vm, id, r))
}

pub fn disabled_by_mode(vm: &Vm, win: ObjId, id: ObjId) -> bool {
    let Ok(ws) = vm.native_state::<WindowState>(win) else {
        return false;
    };
    let Some(&top) = ws.modal_layers.last() else {
        return false;
    };
    !is_descendant_or_self(vm, id, top)
}

pub fn node_enabled(vm: &Vm, id: ObjId) -> bool {
    let mut cur = id;
    let mut has_win = None;
    for _ in 0..64 {
        let Ok(st) = vm.native_state::<LayerState>(cur) else {
            return false;
        };
        if !st.enabled {
            return false;
        }
        has_win = st.window;
        match st.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    if let Some(win) = has_win {
        if disabled_by_mode(vm, win, id) {
            return false;
        }
    }
    true
}

pub fn node_focusable(vm: &Vm, id: ObjId) -> bool {
    let Ok(st) = vm.native_state::<LayerState>(id) else {
        return false;
    };
    if !st.focusable {
        return false;
    }
    // parents must be visible & enabled (self visibility also checked)
    let mut cur = id;
    for _ in 0..64 {
        let Ok(s) = vm.native_state::<LayerState>(cur) else {
            return false;
        };
        if !s.visible || !s.enabled {
            return false;
        }
        match s.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    if let Some(win) = st.window {
        if disabled_by_mode(vm, win, id) {
            return false;
        }
    }
    true
}

pub fn root_of(vm: &Vm, id: ObjId) -> ObjId {
    let mut cur = id;
    for _ in 0..64 {
        match vm.native_state::<LayerState>(cur).ok().and_then(|s| s.parent) {
            Some(p) => cur = p,
            None => return cur,
        }
    }
    cur
}

pub fn tree_preorder(vm: &Vm, root: ObjId) -> Vec<ObjId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push(id);
        let kids = ordered_children(vm, id);
        for k in kids.into_iter().rev() {
            stack.push(k);
        }
    }
    out
}

pub fn search_first_focusable(vm: &Vm, id: ObjId, ignore_chain: bool) -> Option<ObjId> {
    let st = vm.native_state::<LayerState>(id).ok()?;
    if node_focusable(vm, id) && (ignore_chain || st.join_focus_chain) {
        return Some(id);
    }
    for c in ordered_children(vm, id) {
        if let Some(found) = search_first_focusable(vm, c, ignore_chain) {
            return Some(found);
        }
    }
    None
}

pub fn get_next_focusable_candidate(vm: &Vm, id: ObjId) -> Option<ObjId> {
    let root = root_of(vm, id);
    let list = tree_preorder(vm, root);
    let idx = list.iter().position(|x| *x == id)?;
    for &cand in list.iter().skip(idx + 1).chain(list.iter().take(idx)) {
        let Ok(st) = vm.native_state::<LayerState>(cand) else {
            continue;
        };
        if st.join_focus_chain && node_focusable(vm, cand) {
            return Some(cand);
        }
    }
    None
}

pub fn get_prev_focusable_candidate(vm: &Vm, id: ObjId) -> Option<ObjId> {
    let root = root_of(vm, id);
    let list = tree_preorder(vm, root);
    let idx = list.iter().position(|x| *x == id)?;
    for &cand in list.iter().take(idx).rev().chain(list.iter().skip(idx + 1).rev()) {
        let Ok(st) = vm.native_state::<LayerState>(cand) else {
            continue;
        };
        if st.join_focus_chain && node_focusable(vm, cand) {
            return Some(cand);
        }
    }
    None
}

pub fn dispatch_layer_event(
    vm: &mut Vm,
    this: ObjId,
    event_type: &str,
    args: &[Value],
    names: &[&str],
) -> Result<Value, TjsThrow> {
    let owner = match vm.native_state::<LayerState>(this) {
        Ok(st) => st.action_owner,
        Err(_) => None,
    };
    let Some(owner) = owner else {
        return Ok(Value::Void);
    };
    let mut fields: Vec<(&str, Value)> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        fields.push((*name, args.get(i).cloned().unwrap_or(Value::Void)));
    }
    crate::classes::window::invoke_action(vm, owner, event_type, this, &fields)?;
    Ok(Value::Void)
}

pub fn snapshot_enabled(vm: &Vm, root: ObjId) -> Vec<(ObjId, bool)> {
    tree_preorder(vm, root)
        .into_iter()
        .map(|id| (id, node_enabled(vm, id)))
        .collect()
}

pub fn notify_enabled_changes(vm: &mut Vm, before: &[(ObjId, bool)]) -> Result<(), TjsThrow> {
    for (id, was) in before {
        if vm.arena.get(*id).is_none() {
            continue;
        }
        let now = node_enabled(vm, *id);
        if now != *was {
            let ev = if now { "onNodeEnabled" } else { "onNodeDisabled" };
            dispatch_layer_event(vm, *id, ev, &[], &[])?;
        }
    }
    Ok(())
}

fn layer_event_target_valid(vm: &Vm, id: ObjId) -> bool {
    vm.arena
        .get(id)
        .map(|o| !o.invalidated && !o.invalidating)
        .unwrap_or(false)
}

pub fn set_focus_to(
    vm: &mut Vm,
    win: ObjId,
    target: Option<ObjId>,
    direction: bool,
) -> Result<bool, TjsThrow> {
    let raw_prev = vm.native_state::<WindowState>(win)?.focused_layer;
    let prev = raw_prev.filter(|p| {
        vm.arena
            .get(*p)
            .map(|o| !o.invalidated)
            .unwrap_or(false)
            && vm.native_state::<LayerState>(*p).is_ok()
    });
    if raw_prev.is_some() && prev.is_none() {
        vm.native_state_mut::<WindowState>(win)?.focused_layer = None;
    }
    if let Some(t) = target {
        if vm
            .arena
            .get(t)
            .map(|o| o.invalidated)
            .unwrap_or(true)
        {
            return Ok(false);
        }
        if !node_focusable(vm, t) {
            return Ok(false);
        }
        let prev_val = prev.map(Value::Object).unwrap_or(Value::Null);
        if let Ok(st) = vm.native_state_mut::<LayerState>(t) {
            st.focus_work_layer = Some(t);
        }
        let _ = vm.call_method(
            Value::Object(t),
            "onBeforeFocus",
            vec![Value::Object(t), prev_val.clone(), Value::bool(direction)],
        )?;
        let resolved = vm
            .native_state::<LayerState>(t)
            .ok()
            .and_then(|s| s.focus_work_layer);
        if let Some(l) = resolved {
            if vm.arena.get(l).map(|o| o.invalidated).unwrap_or(true) || !node_focusable(vm, l) {
                return Ok(false);
            }
            if prev == Some(l) {
                return Ok(false);
            }
            let lock = vm.native_state::<WindowState>(win)?.focus_change_lock;
            if lock {
                return Err(TjsThrow::error("cannot change focus in processing focus"));
            }
            vm.native_state_mut::<WindowState>(win)?.focus_change_lock = true;
            if let Some(p) = prev {
                if let Ok(ps) = vm.native_state_mut::<LayerState>(p) {
                    ps.focused = false;
                }
            }
            vm.native_state_mut::<WindowState>(win)?.focused_layer = Some(l);
            if let Ok(ls) = vm.native_state_mut::<LayerState>(l) {
                ls.focused = true;
            }
            let result = (|| -> Result<(), TjsThrow> {
                if let Some(p) = prev {
                    if layer_event_target_valid(vm, p) {
                        let _ = vm.call_method(
                            Value::Object(p),
                            "onBlur",
                            vec![Value::Object(l)],
                        )?;
                    }
                }
                if layer_event_target_valid(vm, l) {
                    let _ = vm.call_method(
                        Value::Object(l),
                        "onFocus",
                        vec![prev_val.clone(), Value::bool(direction)],
                    )?;
                }
                Ok(())
            })();
            vm.native_state_mut::<WindowState>(win)?.focus_change_lock = false;
            result?;
            Ok(true)
        } else {
            // before-focus resolved to null: clear focus
            if prev.is_none() {
                return Ok(false);
            }
            let lock = vm.native_state::<WindowState>(win)?.focus_change_lock;
            if lock {
                return Err(TjsThrow::error("cannot change focus in processing focus"));
            }
            vm.native_state_mut::<WindowState>(win)?.focus_change_lock = true;
            if let Some(p) = prev {
                if let Ok(ps) = vm.native_state_mut::<LayerState>(p) {
                    ps.focused = false;
                }
            }
            vm.native_state_mut::<WindowState>(win)?.focused_layer = None;
            let result = (|| -> Result<(), TjsThrow> {
                if let Some(p) = prev {
                    if layer_event_target_valid(vm, p) {
                        let _ = vm.call_method(Value::Object(p), "onBlur", vec![Value::Null])?;
                    }
                }
                Ok(())
            })();
            vm.native_state_mut::<WindowState>(win)?.focus_change_lock = false;
            result?;
            Ok(true)
        }
    } else {
        if prev.is_none() {
            return Ok(false);
        }
        let lock = vm.native_state::<WindowState>(win)?.focus_change_lock;
        if lock {
            return Err(TjsThrow::error("cannot change focus in processing focus"));
        }
        vm.native_state_mut::<WindowState>(win)?.focus_change_lock = true;
        if let Some(p) = prev {
            if let Ok(ps) = vm.native_state_mut::<LayerState>(p) {
                ps.focused = false;
            }
        }
        vm.native_state_mut::<WindowState>(win)?.focused_layer = None;
        let result = (|| -> Result<(), TjsThrow> {
            if let Some(p) = prev {
                if layer_event_target_valid(vm, p) {
                    let _ = vm.call_method(Value::Object(p), "onBlur", vec![Value::Null])?;
                }
            }
            Ok(())
        })();
        vm.native_state_mut::<WindowState>(win)?.focus_change_lock = false;
        result?;
        Ok(true)
    }
}

pub fn blur_tree(vm: &mut Vm, root: ObjId, win: ObjId) -> Result<(), TjsThrow> {
    // remove modal state from the tree
    {
        let ws = vm.native_state::<WindowState>(win)?;
        let modal_keep: Vec<ObjId> = ws
            .modal_layers
            .iter()
            .copied()
            .filter(|m| !is_descendant_or_self(vm, *m, root))
            .collect();
        vm.native_state_mut::<WindowState>(win)?.modal_layers = modal_keep;
    }
    // force the layer currently under the mouse inside this tree to leave
    let _ = crate::classes::layer_input::leave_mouse_from_tree(vm, win, root);
    let focused = vm.native_state::<WindowState>(win)?.focused_layer;
    if let Some(f) = focused {
        if is_descendant_or_self(vm, f, root) {
            // compute root's next focusable
            let mut next = None;
            let list = tree_preorder(vm, root_of(vm, root));
            if let Some(pos) = list.iter().position(|x| *x == root) {
                for &cand in list.iter().skip(pos + 1) {
                    if let Ok(st) = vm.native_state::<LayerState>(cand) {
                        if st.join_focus_chain && node_focusable(vm, cand) {
                            next = Some(cand);
                            break;
                        }
                    }
                }
            }
            if next == Some(f) {
                set_focus_to(vm, win, None, true)?;
            } else if let Some(n) = next {
                set_focus_to(vm, win, Some(n), true)?;
            } else {
                set_focus_to(vm, win, None, true)?;
            }
        }
    }
    Ok(())
}

pub fn set_mode_layer(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let Some(win) = vm.native_state::<LayerState>(this)?.window else {
        return Ok(());
    };
    let before = snapshot_enabled(vm, root_of(vm, this));
    {
        let ws = vm.native_state::<WindowState>(win)?;
        let current = ws.modal_layers.last().copied();
        if let Some(cur) = current {
            if is_descendant_or_self(vm, cur, this) {
                return Err(TjsThrow::error("cannot set mode to disabled or modal layer"));
            }
        }
    }
    if !vm.native_state::<LayerState>(this)?.visible {
        vm.native_state_mut::<LayerState>(this)?.visible = true;
    }
    let st = vm.native_state::<LayerState>(this)?;
    let parent_visible = match st.parent {
        Some(p) => node_visible(vm, p).then(|| vm.native_state::<LayerState>(p).map(|s| s.enabled).unwrap_or(false)).unwrap_or(false),
        None => true,
    };
    let enabled = st.enabled;
    if !parent_visible || !enabled {
        let _ = notify_enabled_changes(vm, &before);
        return Err(TjsThrow::error("cannot set mode to disabled or modal layer"));
    }
    let current = vm.native_state::<WindowState>(win)?.modal_layers.last().copied();
    if current == Some(this) {
        let _ = notify_enabled_changes(vm, &before);
        return Err(TjsThrow::error("cannot set mode to disabled or modal layer"));
    }
    let target = search_first_focusable(vm, this, false);
    if target.is_some() {
        let _ = set_focus_to(vm, win, target, true);
    }
    vm.native_state_mut::<WindowState>(win)?.modal_layers.push(this);
    let _ = notify_enabled_changes(vm, &before);
    Ok(())
}

pub fn remove_mode_layer(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let Some(win) = vm.native_state::<LayerState>(this)?.window else {
        return Ok(());
    };
    let has = vm
        .native_state::<WindowState>(win)?
        .modal_layers
        .contains(&this);
    if !has {
        return Ok(());
    }
    let before = snapshot_enabled(vm, root_of(vm, this));
    {
        let ws = vm.native_state_mut::<WindowState>(win)?;
        ws.modal_layers.retain(|m| *m != this);
    }
    let next = {
        let list = tree_preorder(vm, root_of(vm, this));
        let pos = list.iter().position(|x| *x == this);
        let mut next = None;
        if let Some(p) = pos {
            for &cand in list.iter().skip(p + 1) {
                if let Ok(st) = vm.native_state::<LayerState>(cand) {
                    if st.join_focus_chain && node_focusable(vm, cand) {
                        next = Some(cand);
                        break;
                    }
                }
            }
        }
        next
    };
    let _ = set_focus_to(vm, win, next, true);
    let _ = notify_enabled_changes(vm, &before);
    Ok(())
}

// ---------------------------------------------------------------------------
// Hit test
// ---------------------------------------------------------------------------

fn hit_test_pixel(st: &LayerState, x: i64, y: i64) -> bool {
    if st.hit_type == 0 {
        if st.image_width <= 0 || st.image_height <= 0 || st.pixels.is_empty() {
            if x >= 0 && y >= 0 && x < st.width && y < st.height {
                return st.hit_threshold <= 0;
            }
            return false;
        }
        let px = x - st.image_left;
        let py = y - st.image_top;
        if px < 0 || py < 0 || px >= st.image_width || py >= st.image_height {
            return false;
        }
        if st.hit_threshold <= 0 {
            return true;
        }
        let i = ((py * st.image_width + px) * 4 + 3) as usize;
        let a = st.pixels.get(i).copied().unwrap_or(0) as i64;
        a >= st.hit_threshold
    } else if st.hit_type == 1 {
        if !st.has_province || st.province.is_empty() {
            return false;
        }
        let px = x - st.image_left;
        let py = y - st.image_top;
        if px < 0 || py < 0 || px >= st.province_w || py >= st.province_h {
            return false;
        }
        let i = (py * st.province_w + px) as usize;
        st.province.get(i).copied().unwrap_or(0) != 0
    } else {
        true
    }
}

/// Returns (processed/blocked, hit). `x`,`y` are in the coordinates of `id`.
fn hit_test_node(
    vm: &mut Vm,
    id: ObjId,
    x: i64,
    y: i64,
    get_disabled: bool,
    except: Option<ObjId>,
) -> (bool, Option<ObjId>) {
    let (visible, left, top, width, height) = match vm.native_state::<LayerState>(id) {
        Ok(st) => (st.visible, st.left, st.top, st.width, st.height),
        Err(_) => return (false, None),
    };
    if !visible {
        return (false, None);
    }
    let lx = x - left;
    let ly = y - top;
    if lx < 0 || ly < 0 || lx >= width || ly >= height {
        return (false, None);
    }
    let kids = ordered_children(vm, id);
    for c in kids.into_iter().rev() {
        let (got, hit) = hit_test_node(vm, c, lx, ly, get_disabled, except);
        if got {
            return (true, hit);
        }
    }
    if except == Some(id) {
        return (false, None);
    }
    let base_hit = match vm.native_state::<LayerState>(id) {
        Ok(st) => hit_test_pixel(&st, lx, ly),
        Err(_) => return (false, None),
    };
    if !base_hit {
        return (false, None);
    }
    if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
        st.hit_test_work = true;
    }
    if let Err(e) = vm.call_method(
        Value::Object(id),
        "onHitTest",
        vec![Value::Integer(lx), Value::Integer(ly), Value::bool(true)],
    ) {
        eprintln!("[layer] onHitTest failed: {}", e.message());
    }
    let work = match vm.native_state::<LayerState>(id) {
        Ok(st) => st.hit_test_work,
        Err(_) => return (false, None),
    };
    if !work {
        return (false, None);
    }
    if !get_disabled {
        if let Some(win) = vm.native_state::<LayerState>(id).ok().and_then(|st| st.window) {
            if !node_enabled(vm, id) || disabled_by_mode(vm, win, id) {
                return (true, None);
            }
        }
    }
    (true, Some(id))
}

pub fn window_root_layers(vm: &Vm, win: ObjId) -> Vec<ObjId> {
    match vm.native_state::<WindowState>(win) {
        Ok(ws) => ws.root_layers.clone(),
        Err(_) => Vec::new(),
    }
}

/// Frontmost layer at window coordinates.
pub fn layer_at(vm: &mut Vm, win: ObjId, x: i64, y: i64) -> Option<ObjId> {
    let roots = match crate::classes::window::window_input_root(vm, win) {
        Some(r) => vec![r],
        None => window_root_layers(vm, win),
    };
    for r in roots.into_iter().rev() {
        let (got, hit) = hit_test_node(vm, r, x, y, false, None);
        if got {
            return hit;
        }
    }
    None
}

pub fn get_most_front_child_at(
    vm: &mut Vm,
    layer: ObjId,
    x: i64,
    y: i64,
    exclude_self: bool,
    get_disabled: bool,
) -> Option<ObjId> {
    let mut px = x;
    let mut py = y;
    let mut root = layer;
    for _ in 0..256 {
        let st = vm.native_state::<LayerState>(root).ok()?;
        match st.parent {
            Some(p) => {
                px += st.left;
                py += st.top;
                root = p;
            }
            None => break,
        }
    }
    let except = if exclude_self { Some(layer) } else { None };
    let (got, hit) = hit_test_node(vm, root, px, py, get_disabled, except);
    if got {
        hit
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

pub struct RawCache {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl RawCache {
    fn empty(w: usize, h: usize) -> Self {
        RawCache {
            w,
            h,
            px: vec![0u8; w * h * 4],
        }
    }
}

pub fn render_cache_raw(
    vm: &Vm,
    id: ObjId,
    force_visible: bool,
    ignore_transition: bool,
) -> Option<RawCache> {
    let st = vm.native_state::<LayerState>(id).ok()?;
    if !st.visible && !force_visible {
        return None;
    }
    let w = st.width.max(0) as usize;
    let h = st.height.max(0) as usize;

    if !ignore_transition {
        if let Some(tr) = st.transition.as_ref() {
            if tr.active && tr.handler.is_some() {
                let src_alive = vm
                    .arena
                    .get(tr.src)
                    .map(|o| !o.invalidated)
                    .unwrap_or(false);
                if tr.with_children {
                    // The layer cache and source cache are already composited
                    // at their own sizes; blend straight into the output cache
                    // to avoid the extra pad/blend/crop copies.
                    let a = render_cache_raw(vm, id, true, true)
                        .unwrap_or_else(|| RawCache::empty(w, h));
                    let b = if src_alive {
                        render_cache_raw(vm, tr.src, true, true)
                    } else {
                        None
                    };
                    let mut cache = RawCache::empty(w, h);
                    let empty: [u8; 0] = [];
                    let (s2, s2w, s2h) = match &b {
                        Some(b) => (b.px.as_slice(), b.w, b.h),
                        None => (&empty[..], 0usize, 0usize),
                    };
                    if let Some(slot) = &tr.handler {
                        let mut frame = crate::main::plugin::TransitionFrame {
                            elapsed_ms: tr.elapsed_ms,
                            time_ms: tr.time_ms,
                            phase: tr.phase,
                            phase_max: tr.phase_max,
                            layer_type: st.layer_type,
                            width: w,
                            height: h,
                            src1: &a.px,
                            src1_w: a.w,
                            src1_h: a.h,
                            src2: s2,
                            src2_w: s2w,
                            src2_h: s2h,
                            out: &mut cache.px,
                        };
                        slot.process(&mut frame);
                    }
                    return Some(cache);
                } else {
                    let iw = st.image_width.max(0) as usize;
                    let ih = st.image_height.max(0) as usize;
                    let a_len = iw * ih * 4;
                    let has_a = iw > 0 && ih > 0 && st.pixels.len() >= a_len;
                    let a_zero: Vec<u8>;
                    let a_px: &[u8] = if has_a {
                        &st.pixels[..a_len]
                    } else {
                        a_zero = vec![0u8; a_len];
                        &a_zero
                    };
                    let src_layer = if src_alive {
                        vm.native_state::<LayerState>(tr.src).ok()
                    } else {
                        None
                    };
                    let b_resized: Option<Vec<u8>>;
                    let (b_px, bw, bh): (&[u8], usize, usize) = match src_layer {
                        Some(ss) if iw > 0 && ih > 0 => {
                            let siw = ss.image_width.max(0) as usize;
                            let sih = ss.image_height.max(0) as usize;
                            if siw == iw && sih == ih && ss.pixels.len() >= siw * sih * 4 {
                                (&ss.pixels[..siw * sih * 4], siw, sih)
                            } else {
                                b_resized = Some(render::resize_rgba(
                                    &ss.pixels,
                                    siw,
                                    sih,
                                    iw.max(1),
                                    ih.max(1),
                                ));
                                let px = b_resized.as_deref().unwrap_or(&[]);
                                (px, iw.max(1), ih.max(1))
                            }
                        }
                        _ => (&[][..], 0, 0),
                    };
                    if has_a
                        && st.image_left == 0
                        && st.image_top == 0
                        && iw == w
                        && ih == h
                    {
                        // Direct blend into the layer cache (no crop copy).
                        let mut cache = RawCache::empty(w, h);
                        if let Some(slot) = &tr.handler {
                            let mut frame = crate::main::plugin::TransitionFrame {
                                elapsed_ms: tr.elapsed_ms,
                                time_ms: tr.time_ms,
                                phase: tr.phase,
                                phase_max: tr.phase_max,
                                layer_type: st.layer_type,
                                width: iw,
                                height: ih,
                                src1: a_px,
                                src1_w: iw,
                                src1_h: ih,
                                src2: b_px,
                                src2_w: bw,
                                src2_h: bh,
                                out: &mut cache.px,
                            };
                            slot.process(&mut frame);
                        }
                        return Some(cache);
                    }
                    let mut c = RawCache::empty(iw, ih);
                    if let Some(slot) = &tr.handler {
                        let mut frame = crate::main::plugin::TransitionFrame {
                            elapsed_ms: tr.elapsed_ms,
                            time_ms: tr.time_ms,
                            phase: tr.phase,
                            phase_max: tr.phase_max,
                            layer_type: st.layer_type,
                            width: iw,
                            height: ih,
                            src1: a_px,
                            src1_w: iw,
                            src1_h: ih,
                            src2: b_px,
                            src2_w: bw,
                            src2_h: bh,
                            out: &mut c.px,
                        };
                        slot.process(&mut frame);
                    }
                    let mut cache = RawCache::empty(w, h);
                    let ox = st.image_left;
                    let oy = st.image_top;
                    let x0 = (-ox).max(0) as usize;
                    let x1 = ((w as i64 - ox).min(iw as i64)).max(0) as usize;
                    if x0 < x1 && iw > 0 {
                        let len = (x1 - x0) * 4;
                        for y in 0..ih {
                            let ty = oy + y as i64;
                            if ty < 0 || ty >= h as i64 {
                                continue;
                            }
                            let si = (y * iw + x0) * 4;
                            let di = (ty as usize * w + (ox + x0 as i64) as usize) * 4;
                            if si + len <= c.px.len() && di + len <= cache.px.len() {
                                cache.px[di..di + len].copy_from_slice(&c.px[si..si + len]);
                            }
                        }
                    }
                    return Some(cache);
                }
            }
        }
    }

    if w == 0 || h == 0 {
        return Some(RawCache::empty(w, h));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let has_pixels = iw > 0 && ih > 0 && st.pixels.len() >= iw * ih * 4;
    let exact_cover = has_pixels
        && st.image_left == 0
        && st.image_top == 0
        && iw == w
        && ih == h;
    let mut cache = if exact_cover {
        RawCache {
            w,
            h,
            px: st.pixels[..w * h * 4].to_vec(),
        }
    } else {
        let mut cache = RawCache::empty(w, h);
        if has_pixels {
            let ox = st.image_left;
            let oy = st.image_top;
            let sx0 = (-ox).max(0).min(iw as i64);
            let sx1 = (w as i64 - ox).min(iw as i64).max(0);
            let sy0 = (-oy).max(0).min(ih as i64);
            let sy1 = (h as i64 - oy).min(ih as i64).max(0);
            if sx0 < sx1 && sy0 < sy1 {
                let row_bytes = (sx1 - sx0) as usize * 4;
                let dx_start = (ox + sx0) as usize;
                let sx_start = sx0 as usize;
                for y in sy0..sy1 {
                    let ty = (oy + y) as usize;
                    let si = (y as usize * iw + sx_start) * 4;
                    let di = (ty * w + dx_start) * 4;
                    if si + row_bytes <= st.pixels.len() && di + row_bytes <= cache.px.len() {
                        cache.px[di..di + row_bytes]
                            .copy_from_slice(&st.pixels[si..si + row_bytes]);
                    }
                }
            }
        }
        cache
    };
    composite_children_into(vm, id, &mut cache.px, w, h, 0, 0, st.layer_type);
    Some(cache)
}

/// Composite a layer's children into `out` at `(ox, oy)` within the parent's
/// coordinate space. `ltBinder` layers are transparent containers: the
/// reference draws their children directly into the parent target with the
/// parent's display type, so flatten binders recursively.
fn composite_children_into(
    vm: &Vm,
    parent: ObjId,
    out: &mut [u8],
    w: usize,
    h: usize,
    ox: i64,
    oy: i64,
    target_type: i64,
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
        if cst.layer_type == crate::render::layer_blend::LT_BINDER {
            composite_children_into(vm, cid, out, w, h, cleft, ctop, target_type);
            continue;
        }
        let ctype = cst.layer_type;
        let copacity = cst.opacity.clamp(0, 255) as u32;
        let Some((method, hda)) =
            crate::render::layer_blend::method_from_layer_types(ctype, target_type)
        else {
            continue;
        };
        if debug_render2_enabled() && cst.name != "TextDrawDivider" {
            let nb = cst
                .pixels
                .chunks_exact(4)
                .filter(|p| p[0] | p[1] | p[2] != 0)
                .count();
            eprintln!(
                "[blend] parent={:?} child={:?} name={:?} ctype={} target_type={} pos={},{} size={}x{} cc_nonblack={} method={:?} op={} dst_wh={}x{}",
                parent, cid, cst.name, ctype, target_type, cleft, ctop, cst.width, cst.height, nb, method, copacity, w, h
            );
        }
        // Leaf fast path: no children and no active transition; blit the
        // layer bitmap directly instead of materialising a full layer cache.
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
            crate::render::layer_blend::blt_image(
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
        let cc = match render_cache_raw(vm, cid, true, false) {
            Some(c) => c,
            None => continue,
        };
        if cc.w == 0 || cc.h == 0 {
            continue;
        }
        crate::render::layer_blend::blt_image(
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

/// Composite a window's layer tree into an RGBA canvas (straight alpha).
/// If the window's draw device is provided by a plugin (registered via
/// [`crate::classes::window::register_window_draw_device_ops`]), composition
/// is delegated to that device.
pub fn composite_window(vm: &mut Vm, win: ObjId, out: &mut Vec<u8>, ow: usize, oh: usize) {
    // Software composition reads LayerState bitmaps; flush any GPU-published
    // layer frames first so fallback rendering sees the current content.
    crate::render::wgpu_layers::sync_published_layers(vm);
    let dev = vm
        .native_state::<crate::classes::window::WindowState>(win)
        .ok()
        .and_then(|s| s.draw_device);
    if let Some(dev) = dev {
        if let Some(ops) = crate::classes::window::window_draw_device_ops(vm, dev) {
            ops.compose(vm, win, dev, out, ow, oh);
            return;
        }
    }
    composite_window_plain(vm, win, out, ow, oh);
}

fn composite_window_plain(vm: &mut Vm, win: ObjId, out: &mut Vec<u8>, ow: usize, oh: usize) {
    let total_px = ow * oh;
    let total_bytes = total_px * 4;
    let roots = window_root_layers(vm, win);
    let mut start_index = 0usize;
    let mut out_ready = false;

    // Fast path: when the bottom-most drawn root is an opaque full-canvas
    // layer, build the output buffer directly from it instead of clearing the
    // window first and blitting the layer over it.
    let mut first_drawn = None;
    for (i, &r) in roots.iter().enumerate() {
        if let Ok(st) = vm.native_state::<LayerState>(r) {
            if st.visible && st.opacity > 0 {
                first_drawn = Some((i, r));
                break;
            }
        }
    }
    if let Some((idx, root)) = first_drawn {
        let info = vm.native_state::<LayerState>(root).ok().and_then(|st| {
            let transition_active = st
                .transition
                .as_ref()
                .map(|t| t.active)
                .unwrap_or(false);
            if !st.visible
                || st.opacity.clamp(0, 255) != 255
                || st.layer_type != crate::render::layer_blend::LT_OPAQUE
                || st.left != 0
                || st.top != 0
                || st.width != ow as i64
                || st.height != oh as i64
                || transition_active
            {
                return None;
            }
            let iw = st.image_width.max(0) as usize;
            let ih = st.image_height.max(0) as usize;
            let has_pixels = iw > 0 && ih > 0 && st.pixels.len() >= iw * ih * 4;
            let exact = has_pixels
                && st.image_left == 0
                && st.image_top == 0
                && iw == ow
                && ih == oh;
            if exact {
                return Some((st.pixels[..total_bytes].to_vec(), st.layer_type));
            }
            let mut base = vec![0u8; total_bytes];
            if has_pixels {
                let ox = st.image_left;
                let oy = st.image_top;
                let sx0 = (-ox).max(0).min(iw as i64);
                let sx1 = (ow as i64 - ox).min(iw as i64).max(0);
                let sy0 = (-oy).max(0).min(ih as i64);
                let sy1 = (oh as i64 - oy).min(ih as i64).max(0);
                if sx0 < sx1 && sy0 < sy1 {
                    let row_bytes = (sx1 - sx0) as usize * 4;
                    let dx_start = (ox + sx0) as usize;
                    let sx_start = sx0 as usize;
                    for y in sy0..sy1 {
                        let ty = (oy + y) as usize;
                        let si = (y as usize * iw + sx_start) * 4;
                        let di = (ty * ow + dx_start) * 4;
                        if si + row_bytes <= st.pixels.len() && di + row_bytes <= base.len() {
                            base[di..di + row_bytes]
                                .copy_from_slice(&st.pixels[si..si + row_bytes]);
                        }
                    }
                }
            }
            Some((base, st.layer_type))
        });
        if let Some((base, layer_type)) = info {
            *out = base;
            composite_children_into(vm, root, out, ow, oh, 0, 0, layer_type);
            out_ready = true;
            start_index = idx + 1;
        }
    }

    if !out_ready {
        out.clear();
        out.reserve(total_bytes);
        let mut block = [0u8; 4096];
        for px in block.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let block_px = block.len() / 4;
        let mut left = total_px;
        while left > 0 {
            let n = left.min(block_px);
            out.extend_from_slice(&block[..n * 4]);
            left -= n;
        }
    }
    for &r in roots.iter().skip(start_index) {
        composite_root_into(vm, r, out, ow, oh);
    }
    composite_window_video_overlays(vm, win, out, ow, oh);
    // The window content is opaque; opaque layers may carry zeroed alpha in the
    // source pixels (like the original screen blit path), so normalize alpha.
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    if debug_render_enabled() {
        let nonblack = out
            .chunks_exact(4)
            .filter(|p| p[0] | p[1] | p[2] != 0)
            .count();
        eprintln!("[render] final {}x{} nonblack={}", ow, oh, nonblack);
    }
}

/// Render the ordinary Layer tree of `win` into a transparent RGBA buffer
/// (reference LayerManager DrawBuffer with hold-alpha off), used by plugin
/// draw devices that composite it over their own content.
pub fn composite_window_layers_rgba(
    vm: &mut Vm,
    win: ObjId,
    ow: usize,
    oh: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; ow * oh * 4];
    composite_layers_into(vm, win, &mut out, ow, oh);
    out
}

/// Render one top-level layer tree (a single reference LayerManager primary
/// layer) into a transparent RGBA buffer, as the D3D draw device does for the
/// active page.
pub fn composite_root_layer_rgba(
    vm: &mut Vm,
    root: ObjId,
    ow: usize,
    oh: usize,
) -> Vec<u8> {
    crate::render::wgpu_layers::sync_published_layers(vm);
    let mut out = vec![0u8; ow * oh * 4];
    composite_root_into(vm, root, &mut out, ow, oh);
    out
}

/// Default software window composition (used by plugin draw devices that
/// delegate frame composition back to the core Layer compositor).
pub fn composite_window_default(vm: &mut Vm, win: ObjId, out: &mut Vec<u8>, ow: usize, oh: usize) {
    crate::render::wgpu_layers::sync_published_layers(vm);
    composite_window_plain(vm, win, out, ow, oh);
}

fn composite_root_into(vm: &Vm, r: ObjId, out: &mut [u8], ow: usize, oh: usize) {
    let Ok(rst) = vm.native_state::<LayerState>(r) else {
        return;
    };
    if !rst.visible || rst.opacity <= 0 {
        return;
    }
    let rtype = rst.layer_type;
    if rtype == crate::render::layer_blend::LT_BINDER {
        composite_children_into(
            vm,
            r,
            out,
            ow,
            oh,
            rst.left,
            rst.top,
            crate::render::layer_blend::LT_OPAQUE,
        );
        return;
    }
    let left = rst.left;
    let top = rst.top;
    let rop = rst.opacity.clamp(0, 255) as u32;
    let Some((method, hda)) = crate::render::layer_blend::method_for_window(rtype, rop, false) else {
        return;
    };
    let transition_active = rst
        .transition
        .as_ref()
        .map(|t| t.active)
        .unwrap_or(false);
    let iw = rst.image_width.max(0) as usize;
    let ih = rst.image_height.max(0) as usize;
    let ww = rst.width.max(0) as usize;
    let hh = rst.height.max(0) as usize;
    if rst.children.is_empty()
        && !transition_active
        && iw > 0
        && ih > 0
        && rst.pixels.len() >= iw * ih * 4
        && rst.image_left == 0
        && rst.image_top == 0
        && iw == ww
        && ih == hh
    {
        crate::render::layer_blend::blt_image(
            out,
            ow,
            oh,
            left,
            top,
            Some((0, 0, ow as i64, oh as i64)),
            &rst.pixels,
            iw,
            ih,
            method,
            rop,
            hda,
        );
        return;
    }
    let rc = match render_cache_raw(vm, r, false, false) {
        Some(c) => c,
        None => return,
    };
    if rc.w == 0 || rc.h == 0 {
        return;
    }
    crate::render::layer_blend::blt_image(
        out,
        ow,
        oh,
        left,
        top,
        Some((0, 0, ow as i64, oh as i64)),
        &rc.px,
        rc.w,
        rc.h,
        method,
        rop,
        hda,
    );
}

fn composite_layers_into(vm: &mut Vm, win: ObjId, out: &mut [u8], ow: usize, oh: usize) {
    if debug_render_enabled() {
        let roots = window_root_layers(vm, win);
        eprintln!("[render] win={:?} roots={} child visible unknown", win, roots.len());
        fn dump(vm: &Vm, id: ObjId, depth: usize) {
            if let Ok(st) = vm.native_state::<LayerState>(id) {
                let mut nonblack = 0usize;
                let mut bb = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
                let iw = st.image_width.max(0);
                for (i, p) in st.pixels.chunks_exact(4).enumerate() {
                    if p[0] | p[1] | p[2] != 0 {
                        nonblack += 1;
                        if iw > 0 {
                            let x = (i as i64) % iw;
                            let y = (i as i64) / iw;
                            bb.0 = bb.0.min(x);
                            bb.1 = bb.1.min(y);
                            bb.2 = bb.2.max(x);
                            bb.3 = bb.3.max(y);
                        }
                    }
                }
                let pix_len = st.pixels.len() / 4;
                eprintln!(
                    "[render] {}{:?} name={:?} type={} vis={} l/t={}/{} w/h={}/{} img_pos={}/{} img={}x{} px_len={} px_nonblack={} bbox={:?} op={} children={} clip={} trans={} tr_active={}",
                    " ".repeat(depth),
                    id,
                    st.name,
                    st.layer_type,
                    st.visible,
                    st.left,
                    st.top,
                    st.width,
                    st.height,
                    st.image_left,
                    st.image_top,
                    st.image_width,
                    st.image_height,
                    pix_len,
                    nonblack,
                    bb,
                    st.opacity,
                    st.children.len(),
                    st.clip_enabled,
                    st.transition.is_some(),
                    st.transition.as_ref().map(|t| t.active).unwrap_or(false),
                );
                for c in &st.children {
                    dump(vm, *c, depth + 1);
                }
            }
        }
        for r in &roots {
            dump(vm, *r, 0);
        }
    }
    let roots = window_root_layers(vm, win);
    for r in roots {
        composite_root_into(vm, r, out, ow, oh);
    }
}

fn composite_video_overlays_impl(vm: &Vm, win: ObjId, out: &mut [u8], ow: usize, oh: usize) {
    let Some(h) = host_handle(vm) else {
        return;
    };
    let ids = h.borrow().overlays.clone();
    for id in ids {
        if vm.arena.get(id).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let Ok(st) = vm.native_state::<crate::classes::video::VideoOverlayState>(id) else {
            continue;
        };
        if st.mode == 1 || !st.visible || st.window != Some(win) {
            continue;
        }
        let Some(frame) = st.overlay_frame.as_ref() else {
            continue;
        };
        let sw = frame.width as usize;
        let sh = frame.height as usize;
        if sw == 0 || sh == 0 || frame.rgba.len() < sw * sh * 4 {
            continue;
        }
        let dw = if st.width > 0 {
            st.width as usize
        } else {
            sw
        };
        let dh = if st.height > 0 {
            st.height as usize
        } else {
            sh
        };
        if dw == 0 || dh == 0 {
            continue;
        }
        let scaled;
        let src: &[u8] = if sw == dw && sh == dh {
            &frame.rgba
        } else {
            scaled = render::resize_rgba(&frame.rgba, sw, sh, dw, dh);
            &scaled
        };
        let left = st.left;
        let top = st.top;
        for y in 0..dh {
            let ty = top + y as i64;
            if ty < 0 || ty >= oh as i64 {
                continue;
            }
            for x in 0..dw {
                let tx = left + x as i64;
                if tx < 0 || tx >= ow as i64 {
                    continue;
                }
                let si = (y * dw + x) * 4;
                if si + 4 > src.len() {
                    continue;
                }
                let di = (ty as usize * ow + tx as usize) * 4;
                if di + 4 <= out.len() {
                    out[di..di + 4].copy_from_slice(&src[si..si + 4]);
                }
            }
        }
    }
}

/// Composite active non-layer-mode video overlays on top of a window frame.
/// Generic core primitive shared by draw-device implementations.
pub fn composite_window_video_overlays(
    vm: &Vm,
    win: ObjId,
    out: &mut [u8],
    ow: usize,
    oh: usize,
) {
    composite_video_overlays_impl(vm, win, out, ow, oh)
}

pub(crate) fn window_canvas_size(vm: &Vm, id: ObjId) -> (u32, u32) {
    if let Ok(ws) = vm.native_state::<WindowState>(id) {
        // Reference draw buffer size follows the primary layer rect, not the
        // window paint box (high-resolution games set a smaller window and
        // present the primary layer scaled down).
        if let Some(primary) = ws.primary_layer {
            if let Ok(ls) = vm.native_state::<LayerState>(primary) {
                if ls.width > 0 && ls.height > 0 {
                    return (ls.width as u32, ls.height as u32);
                }
            }
        }
        let w = if ws.inner_width > 0 {
            ws.inner_width
        } else if ws.width > 0 {
            ws.width
        } else {
            640
        };
        let h = if ws.inner_height > 0 {
            ws.inner_height
        } else if ws.height > 0 {
            ws.height
        } else {
            480
        };
        return (w as u32, h as u32);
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

/// Currently active (front-most) window. Mirrors `TVPGetActiveWindow()` with
/// the `TVPWindowHidden` fallback to the last visible window in the list.
pub fn active_window_id(vm: &Vm) -> Option<ObjId> {
    let h = host_handle(vm)?;
    let hb = h.borrow();
    if let Some(a) = hb.active_window {
        if window_usable(vm, a) {
            return Some(a);
        }
    }
    for &w in hb.windows.iter().rev() {
        if window_usable(vm, w) {
            return Some(w);
        }
    }
    None
}

/// Host window canvas size (main window's client size).
pub fn host_canvas_size(vm: &Vm) -> (u32, u32) {
    if let Some(h) = host_handle(vm) {
        let hb = h.borrow();
        if let Some(mw) = hb.main_window {
            if vm.arena.get(mw).is_some() {
                return window_canvas_size(vm, mw);
            }
        }
        let w = if hb.screen_width > 0 { hb.screen_width as u32 } else { 640 };
        let hgt = if hb.screen_height > 0 { hb.screen_height as u32 } else { 480 };
        return (w, hgt);
    }
    (640, 480)
}

/// Letterbox transform for rendering `win` into the host canvas.
fn letterbox_transform(vm: &Vm, win: ObjId, host_w: u32, host_h: u32) -> (f64, f64, f64, u32, u32) {
    let (aw, ah) = window_canvas_size(vm, win);
    let host_wf = host_w.max(1) as f64;
    let host_hf = host_h.max(1) as f64;
    let awf = aw.max(1) as f64;
    let ahf = ah.max(1) as f64;
    let scale = (host_wf / awf).min(host_hf / ahf);
    let xpos = (host_wf - scale * awf) / 2.0;
    let ypos = (host_hf - scale * ahf) / 2.0;
    (scale, xpos, ypos, aw, ah)
}

/// Actual OS window client size in physical pixels, used as the presentation
/// viewport like the reference `winWidth/winHeight`. Falls back to the host
/// canvas size before the platform window exists (harness/headless).
pub fn viewport_size(vm: &Vm) -> (u32, u32) {
    if let Some(h) = host_handle(vm) {
        if let Some((w, hgt)) = h.borrow().window_px {
            if w > 0 && hgt > 0 {
                return (w, hgt);
            }
        }
    }
    host_canvas_size(vm)
}

/// Map OS-window coordinates to the active window's local coordinates using
/// the same letterbox transform the reference stores on the active sprite
/// (`(x - sprite.xPos) / sprite.scale`).
pub fn active_window_point(vm: &Vm, hx: i64, hy: i64) -> Option<(ObjId, i64, i64)> {
    let win = active_window_id(vm)?;
    let (vw, vh) = viewport_size(vm);
    let (scale, xpos, ypos, _, _) = letterbox_transform(vm, win, vw, vh);
    if scale <= 0.0 {
        return None;
    }
    let lx = ((hx as f64 - xpos) / scale) as i64;
    let ly = ((hy as f64 - ypos) / scale) as i64;
    Some((win, lx, ly))
}

/// Reference `tTJSNI_BaseLayer::BeforeCompletion`: fire `onPaint` for every
/// layer in the window's tree whose `callOnPaint` flag is set, clearing the
/// flag first (script `update()`/`callOnPaint = true` is deferred until the
/// next frame completion, after the caller has finished mutating state).
pub fn layers_before_completion(vm: &mut Vm, win: ObjId) {
    // Collect layers flagged callOnPaint with a single iterative preorder walk
    // (materialising tree_preorder + linear dedup was O(n^2) on large scenes).
    let Ok(ws) = vm.native_state::<WindowState>(win) else {
        return;
    };
    let mut stack: Vec<ObjId> = ws.root_layers.iter().rev().copied().collect();
    let mut paint: Vec<ObjId> = Vec::new();
    while let Some(id) = stack.pop() {
        if vm
            .arena
            .get(id)
            .map(|o| o.invalidated)
            .unwrap_or(true)
        {
            continue;
        }
        if let Ok(st) = vm.native_state::<LayerState>(id) {
            if st.call_on_paint {
                paint.push(id);
            }
            for &c in st.children.iter().rev() {
                stack.push(c);
            }
        }
    }
    for id in paint {
        let should = match vm.native_state::<LayerState>(id) {
            Ok(st) => st.call_on_paint,
            Err(_) => false,
        };
        if !should {
            continue;
        }
        if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
            st.call_on_paint = false;
        }
        if let Err(e) = vm.call_method(Value::Object(id), "onPaint", Vec::new()) {
            eprintln!("[layer] onPaint failed: {}", e.message());
        }
    }
}

/// Render the active window into a virtual OS window of `win_w x win_h`
/// physical pixels using the same letterbox/bilinear scaling as the platform
/// presenter (used by offscreen `AutoTest.captureWindow`).
pub fn render_presented_frame(vm: &mut Vm, win_w: u32, win_h: u32) -> (u32, u32, Vec<u8>) {
    let win_w = win_w.max(1);
    let win_h = win_h.max(1);
    let (sw, sh, src) = render_active_window_frame(vm);
    let total = (win_w as usize) * (win_h as usize) * 4;
    // Common case: the active window already matches the viewport size 1:1,
    // so the frame buffer can be reused directly (no scale / conversion pass).
    if sw == win_w && sh == win_h && src.len() == total {
        // Every capture / composite path already normalises alpha to 255.
        return (win_w, win_h, src);
    }
    let mut out = vec![0u8; total];
    crate::render::present_scale_rgba(&mut out, win_w, win_h, &src, sw, sh);
    (win_w, win_h, out)
}

/// Try the active window's plugin GPU render path (wgpu). The hook renders
/// and presents the complete frame; returns false when unsupported.
#[cfg(target_arch = "wasm32")]
pub fn try_render_gpu_frame(_vm: &mut Vm) -> bool {
    false
}

/// Try the active window's plugin GPU render path (wgpu). The hook renders
/// and presents the complete frame; returns false when unsupported.
#[cfg(not(target_arch = "wasm32"))]
pub fn try_render_gpu_frame(vm: &mut Vm) -> bool {
    let Some(win) = active_window_id(vm) else {
        if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
            eprintln!("[path] no active window");
        }
        return false;
    };
    let dev = vm
        .native_state::<WindowState>(win)
        .ok()
        .and_then(|s| s.draw_device);
    if let Some(dev) = dev {
        if let Some(ops) = crate::classes::window::window_draw_device_ops(vm, dev) {
            let Some(host) = crate::render::wgpu_ctx::ensure() else {
                if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                    eprintln!("[path] wgpu ensure failed (dev branch)");
                }
                return false;
            };
            layers_before_completion(vm, win);
            if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                use std::sync::atomic::{AtomicU64, Ordering};
                static N: AtomicU64 = AtomicU64::new(0);
                let n = N.fetch_add(1, Ordering::Relaxed);
                if n % 60 == 0 {
                    eprintln!("[path] draw_device gpu_render n={}", n);
                }
            }
            return ops.gpu_render(vm, win, dev, &host);
        }
    }
    let Some(host) = crate::render::wgpu_ctx::ensure() else {
        if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
            eprintln!("[path] wgpu ensure failed (layers branch)");
        }
        return false;
    };
    layers_before_completion(vm, win);
    let (aw, ah) = window_canvas_size(vm, win);
    if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        if n % 60 == 0 {
            eprintln!("[path] wgpu_layers render_window_frame n={}", n);
        }
    }
    crate::render::wgpu_layers::render_window_frame(vm, win, &host, aw, ah, true).is_some()
}

/// Try the active window's plugin GPU capture path (offscreen readback).
#[cfg(target_arch = "wasm32")]
pub fn try_capture_gpu_frame(_vm: &mut Vm) -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// wasm: async GPU capture (WebGPU readback is awaited by the web host).
#[cfg(target_arch = "wasm32")]
pub async fn try_capture_gpu_frame_async(vm: &mut Vm) -> Option<(u32, u32, Vec<u8>)> {
    let win = active_window_id(vm)?;
    let dev = vm
        .native_state::<WindowState>(win)
        .ok()
        .and_then(|s| s.draw_device);
    if let Some(dev) = dev {
        if let Some(ops) = crate::classes::window::window_draw_device_ops(vm, dev) {
            let host = crate::render::wgpu_ctx::current()?;
            layers_before_completion(vm, win);
            return ops.gpu_capture_async(vm, win, dev, &host).await;
        }
    }
    let host = crate::render::wgpu_ctx::current()?;
    layers_before_completion(vm, win);
    crate::render::wgpu_layers::capture_window_frame_async(vm, win, &host).await
}

/// wasm: render the active window at native size (async GPU capture first).
#[cfg(target_arch = "wasm32")]
pub async fn render_active_window_frame_async(vm: &mut Vm) -> (u32, u32, Vec<u8>) {
    if let Some(f) = try_capture_gpu_frame_async(vm).await {
        return f;
    }
    render_active_window_frame(vm)
}

/// wasm: render the active window letterboxed into the host viewport, using
/// the async GPU capture path when a WebGPU host is active.
#[cfg(target_arch = "wasm32")]
pub async fn render_viewport_frame_async(vm: &mut Vm) -> (u32, u32, Vec<u8>) {
    let (vw, vh) = viewport_size(vm);
    let win_w = vw.max(1);
    let win_h = vh.max(1);
    let (sw, sh, src) = render_active_window_frame_async(vm).await;
    let mut buf = vec![0u32; (win_w as usize) * (win_h as usize)];
    crate::render::present_scale(&mut buf, win_w, win_h, &src, sw, sh);
    let mut out = vec![0u8; (win_w as usize) * (win_h as usize) * 4];
    for (i, px) in buf.iter().enumerate() {
        let o = i * 4;
        out[o] = ((px >> 16) & 0xff) as u8;
        out[o + 1] = ((px >> 8) & 0xff) as u8;
        out[o + 2] = (px & 0xff) as u8;
        out[o + 3] = 255;
    }
    (win_w, win_h, out)
}

/// Try the active window's plugin GPU capture path (offscreen readback).
#[cfg(not(target_arch = "wasm32"))]
pub fn try_capture_gpu_frame(vm: &mut Vm) -> Option<(u32, u32, Vec<u8>)> {
    let win = active_window_id(vm)?;
    let dev = vm
        .native_state::<WindowState>(win)
        .ok()
        .and_then(|s| s.draw_device);
    if let Some(dev) = dev {
        if let Some(ops) = crate::classes::window::window_draw_device_ops(vm, dev) {
            let host = crate::render::wgpu_ctx::ensure()?;
            layers_before_completion(vm, win);
            return ops.gpu_capture(vm, win, dev, &host);
        }
    }
    // Core GPU capture only runs when the shared wgpu runtime was already
    // initialised by the application; headless callers such as the software
    // compositor benchmark keep the pure software path.
    let host = crate::render::wgpu_ctx::current()?;
    layers_before_completion(vm, win);
    crate::render::wgpu_layers::capture_window_frame(vm, win, &host)
}

/// Start an asynchronous GPU capture of the active window (core layer tree).
/// The GPU composes and copies the frame while the CPU continues; collect the
/// pixels later with finish_pipelined_capture.
#[cfg(not(target_arch = "wasm32"))]
pub fn start_pipelined_capture(
    vm: &mut Vm,
) -> Option<crate::render::wgpu_ctx::PendingReadback> {
    let win = active_window_id(vm)?;
    let dev = vm
        .native_state::<WindowState>(win)
        .ok()
        .and_then(|s| s.draw_device);
    if let Some(dev) = dev {
        if let Some(ops) = crate::classes::window::window_draw_device_ops(vm, dev) {
            let host = crate::render::wgpu_ctx::ensure()?;
            layers_before_completion(vm, win);
            return ops.gpu_capture_start(vm, win, dev, &host);
        }
    }
    let host = crate::render::wgpu_ctx::current()?;
    layers_before_completion(vm, win);
    crate::render::wgpu_layers::capture_window_frame_start(vm, win, &host)
}

/// Finish a capture started by start_pipelined_capture and letterbox it into
/// the host viewport exactly like render_viewport_frame.
#[cfg(not(target_arch = "wasm32"))]
pub fn finish_pipelined_capture(
    vm: &mut Vm,
    pending: crate::render::wgpu_ctx::PendingReadback,
) -> Option<(u32, u32, Vec<u8>)> {
    let host = crate::render::wgpu_ctx::current()?;
    let (sw, sh, src) = pending.finish(&host)?;
    let (vw, vh) = viewport_size(vm);
    let win_w = vw.max(1);
    let win_h = vh.max(1);
    let total = (win_w as usize) * (win_h as usize) * 4;
    if sw == win_w && sh == win_h && src.len() == total {
        return Some((win_w, win_h, src));
    }
    let mut out = vec![0u8; total];
    crate::render::present_scale_rgba(&mut out, win_w, win_h, &src, sw, sh);
    Some((win_w, win_h, out))
}

/// Render the active window at its native content size (no host-canvas
/// letterboxing). The platform presenter scales this frame into the OS
/// window like the reference `TVPRenderOnce` active-window sprite path.
pub fn render_active_window_frame(vm: &mut Vm) -> (u32, u32, Vec<u8>) {
    if let Some(f) = try_capture_gpu_frame(vm) {
        return f;
    }
    if let Some(win) = active_window_id(vm) {
        let (aw, ah) = window_canvas_size(vm, win);
        if aw > 0 && ah > 0 {
            layers_before_completion(vm, win);
            let mut out = Vec::new();
            composite_window(vm, win, &mut out, aw as usize, ah as usize);
            if out.len() == (aw as usize) * (ah as usize) * 4 {
                return (aw, ah, out);
            }
        }
    }
    let (hw, hh) = host_canvas_size(vm);
    let mut out = vec![0u8; (hw as usize) * (hh as usize) * 4];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    (hw, hh, out)
}

/// Render the active window presented into the host viewport
/// (`viewport_size`): the active window's texture is letterboxed into the
/// host canvas with the same transform `active_window_point` uses for input
/// (mirrors NimbusVN's `TVPCalcLetterbox` + compositor presentation).
pub fn render_viewport_frame(vm: &mut Vm) -> (u32, u32, Vec<u8>) {
    let (vw, vh) = viewport_size(vm);
    render_presented_frame(vm, vw, vh)
}

/// Render the active window letterboxed into the host canvas, like
/// `TVPRenderOnce` (default non-stretch mode).
pub fn render_active_frame(vm: &mut Vm) -> (u32, u32, Vec<u8>) {
    let (hw, hh) = host_canvas_size(vm);
    let Some(win) = active_window_id(vm) else {
        let mut out = vec![0u8; (hw as usize) * (hh as usize) * 4];
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
        return (hw, hh, out);
    };
    layers_before_completion(vm, win);
    let gpu_content = try_capture_gpu_frame(vm);
    let (scale, xpos, ypos, aw, ah) = letterbox_transform(vm, win, hw, hh);
    let gpu_match = gpu_content.filter(|(gw, gh, px)| {
        *gw == aw && *gh == ah && px.len() == (aw as usize) * (ah as usize) * 4
    });
    if aw == hw && ah == hh {
        if let Some((_, _, px)) = gpu_match {
            return (hw, hh, px);
        }
        let mut out = Vec::new();
        composite_window(vm, win, &mut out, hw as usize, hh as usize);
        return (hw, hh, out);
    }
    let content = match gpu_match {
        Some((_, _, px)) => px,
        None => {
            let mut c = Vec::new();
            composite_window(vm, win, &mut c, aw as usize, ah as usize);
            c
        }
    };
    let (ow, oh) = (hw as usize, hh as usize);
    let mut out = vec![0u8; ow * oh * 4];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    if aw == 0 || ah == 0 || scale <= 0.0 {
        return (hw, hh, out);
    }
    let dw = (scale * aw as f64).round() as i64;
    let dh = (scale * ah as f64).round() as i64;
    let x0 = xpos.round() as i64;
    let y0 = ypos.round() as i64;
    let iw = aw as usize;
    let ih = ah as usize;
    for dy in 0..dh {
        let ty = y0 + dy;
        if ty < 0 || ty >= oh as i64 {
            continue;
        }
        let sy = (((dy as f64 + 0.5) / (dh as f64 / ih as f64)) as usize).min(ih - 1);
        let src_row = sy * iw * 4;
        let dst_row = ty as usize * ow * 4;
        for dx in 0..dw {
            let tx = x0 + dx;
            if tx < 0 || tx >= ow as i64 {
                continue;
            }
            let sx = (((dx as f64 + 0.5) / (dw as f64 / iw as f64)) as usize).min(iw - 1);
            let si = src_row + sx * 4;
            let di = dst_row + tx as usize * 4;
            out[di..di + 4].copy_from_slice(&content[si..si + 4]);
        }
    }
    (hw, hh, out)
}

// ---------------------------------------------------------------------------
// Transitions
// ---------------------------------------------------------------------------

fn layer_order_mode(vm: &Vm, id: ObjId) -> bool {
    vm.native_state::<LayerState>(id)
        .map(|s| s.absolute_order_mode)
        .unwrap_or(false)
}

fn layer_absolute_index(vm: &Vm, id: ObjId) -> i64 {
    let Ok(st) = vm.native_state::<LayerState>(id) else {
        return 0;
    };
    let Some(pid) = st.parent else {
        return 0;
    };
    let Ok(pst) = vm.native_state::<LayerState>(pid) else {
        return 0;
    };
    if pst.absolute_order_mode {
        st.absolute_order_index
    } else {
        pst.children
            .iter()
            .position(|x| *x == id)
            .map(|i| i as i64)
            .unwrap_or(0)
    }
}

/// Retrieves "ancestor"'s child that is an ancestor of `this` (can be `this`
/// itself), mirroring `tTJSNI_BaseLayer::GetAncestorChild`.
fn find_ancestor_child(vm: &Vm, this: ObjId, ancestor: ObjId) -> Option<ObjId> {
    let mut c = this;
    loop {
        let p = vm.native_state::<LayerState>(c).ok()?.parent?;
        if p == ancestor {
            return Some(c);
        }
        c = p;
    }
}

fn exchange_part(vm: &mut Vm, id: ObjId) {
    let (parent, window) = match vm.native_state::<LayerState>(id) {
        Ok(s) => (s.parent, s.window),
        Err(_) => return,
    };
    if let Some(pid) = parent {
        if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
            pst.children.retain(|x| *x != id);
        }
    } else if let Some(w) = window {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
            ws.root_layers.retain(|x| *x != id);
        }
    }
    if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
        st.parent = None;
    }
}

fn exchange_join(vm: &mut Vm, id: ObjId, parent: Option<ObjId>, window: Option<ObjId>) {
    let win = parent
        .and_then(|p| {
            vm.native_state::<LayerState>(p)
                .ok()
                .and_then(|s| s.window)
        })
        .or(window);
    if let Some(pid) = parent {
        let prev_children: Vec<ObjId> = vm
            .native_state::<LayerState>(pid)
            .map(|s| s.children.clone())
            .unwrap_or_default();
        let mode = layer_order_mode(vm, pid);
        if mode {
            if let Some(&last) = prev_children.last() {
                let last_abs = vm
                    .native_state::<LayerState>(last)
                    .map(|s| s.absolute_order_index)
                    .unwrap_or(0);
                if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
                    st.absolute_order_index = last_abs + 1;
                }
            }
        }
        if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
            pst.children.push(id);
        }
        if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
            st.parent = Some(pid);
            st.is_primary = false;
            st.window = win;
            st.action_owner = win;
        }
    } else {
        if let Some(w) = win {
            if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
                if !ws.root_layers.contains(&id) {
                    ws.root_layers.push(id);
                    if trace_order_enabled() {
                        let nm = vm.native_state::<LayerState>(id).map(|l| l.name.clone()).unwrap_or_default();
                        eprintln!("[exchange-join-root] {:?}", nm);
                    }
                }
            }
        }
        if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
            st.parent = None;
            st.is_primary = false;
            st.window = win;
            st.action_owner = win;
        }
    }
}

/// `SetAbsoluteOrderIndex` (physical reorder by absolute index).
pub fn set_layer_absolute_index(vm: &mut Vm, id: ObjId, idx: i64) -> Result<(), TjsThrow> {
    let Some(pid) = vm.native_state::<LayerState>(id)?.parent else {
        return Ok(());
    };
    let (mode, kids) = {
        let pst = vm.native_state::<LayerState>(pid)?;
        (pst.absolute_order_mode, pst.children.clone())
    };
    if !mode {
        if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
            pst.absolute_order_mode = true;
        }
        for (i, c) in kids.iter().enumerate() {
            if let Ok(cs) = vm.native_state_mut::<LayerState>(*c) {
                cs.absolute_order_index = i as i64;
            }
        }
    }
    let Some(from) = kids.iter().position(|x| *x == id) else {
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
    vm.native_state_mut::<LayerState>(id)?.absolute_order_index = idx;
    Ok(())
}

/// `SetOrderIndex` (position in relative order mode).
fn set_layer_order_index(vm: &mut Vm, id: ObjId, idx: i64) -> Result<(), TjsThrow> {
    let Some(pid) = vm.native_state::<LayerState>(id)?.parent else {
        return Ok(());
    };
    let pst = vm.native_state_mut::<LayerState>(pid)?;
    pst.absolute_order_mode = false;
    if let Some(pos) = pst.children.iter().position(|x| *x == id) {
        pst.children.remove(pos);
    }
    let len = pst.children.len() as i64;
    let idx = idx.clamp(0, len) as usize;
    pst.children.insert(idx, id);
    Ok(())
}

/// Faithful port of `tTJSNI_BaseLayer::Exchange` (used by transition completion
/// and `Layer.exchange`-style tree swaps).
pub fn exchange_layers(vm: &mut Vm, a: ObjId, b: ObjId, keep_children: bool) {
    if a == b {
        return;
    }
    let (Ok(sa), Ok(sb)) = (
        vm.native_state::<LayerState>(a).cloned(),
        vm.native_state::<LayerState>(b).cloned(),
    ) else {
        return;
    };
    let window = sa.window.or(sb.window);
    let this_parent = sa.parent;
    let target_parent = sb.parent;
    let primary_in_window = window.and_then(|w| {
        vm.native_state::<WindowState>(w)
            .ok()
            .and_then(|ws| ws.primary_layer)
    });
    let this_primary = primary_in_window.map(|p| p == a).unwrap_or(sa.is_primary);
    let target_primary = primary_in_window.map(|p| p == b).unwrap_or(sb.is_primary);
    let this_parent_absolute = this_parent.map(|p| layer_order_mode(vm, p)).unwrap_or(true);
    let target_parent_absolute = target_parent.map(|p| layer_order_mode(vm, p)).unwrap_or(true);
    let this_index = layer_absolute_index(vm, a);
    let target_index = layer_absolute_index(vm, b);
    let this_ancestor_child = find_ancestor_child(vm, a, b);
    let target_ancestor_child = find_ancestor_child(vm, b, a);

    exchange_part(vm, a);
    exchange_part(vm, b);

    let this_joined: Option<ObjId>;
    let target_joined: Option<ObjId>;

    if let Some(ac) = this_ancestor_child {
        if ac != a {
            exchange_part(vm, ac);
        }
        if !keep_children {
            exchange_join(vm, a, target_parent, window);
            this_joined = target_parent;
            if this_parent == Some(b) {
                exchange_join(vm, b, Some(a), window);
                target_joined = Some(a);
            } else {
                exchange_join(vm, b, this_parent, window);
                target_joined = this_parent;
            }
        } else {
            let a_kids = vm.native_state::<LayerState>(a).map(|s| s.children.clone()).unwrap_or_default();
            let b_kids = vm.native_state::<LayerState>(b).map(|s| s.children.clone()).unwrap_or_default();
            let a_orders: Vec<i64> = a_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
            let b_orders: Vec<i64> = b_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
            for c in &a_kids { exchange_part(vm, *c); }
            for c in &b_kids { exchange_part(vm, *c); }
            exchange_join(vm, a, target_parent, window);
            this_joined = target_parent;
            if this_parent == Some(b) {
                exchange_join(vm, b, Some(a), window);
                target_joined = Some(a);
            } else {
                exchange_join(vm, b, this_parent, window);
                target_joined = this_parent;
            }
            for c in &a_kids { exchange_join(vm, *c, Some(b), window); }
            for c in &b_kids { exchange_join(vm, *c, Some(a), window); }
            if sa.absolute_order_mode && sb.absolute_order_mode {
                for (c, o) in a_kids.iter().zip(a_orders.iter()) {
                    let _ = set_layer_absolute_index(vm, *c, *o);
                }
                for (c, o) in b_kids.iter().zip(b_orders.iter()) {
                    let _ = set_layer_absolute_index(vm, *c, *o);
                }
            }
        }
        if ac != a {
            exchange_join(vm, ac, Some(a), window);
        }
    } else if let Some(tc) = target_ancestor_child {
        if tc != b {
            exchange_part(vm, tc);
        }
        if !keep_children {
            if target_parent == Some(a) {
                exchange_join(vm, a, Some(b), window);
                this_joined = Some(b);
            } else {
                exchange_join(vm, a, target_parent, window);
                this_joined = target_parent;
            }
            exchange_join(vm, b, this_parent, window);
            target_joined = this_parent;
        } else {
            let a_kids = vm.native_state::<LayerState>(a).map(|s| s.children.clone()).unwrap_or_default();
            let b_kids = vm.native_state::<LayerState>(b).map(|s| s.children.clone()).unwrap_or_default();
            let a_orders: Vec<i64> = a_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
            let b_orders: Vec<i64> = b_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
            for c in &a_kids { exchange_part(vm, *c); }
            for c in &b_kids { exchange_part(vm, *c); }
            if target_parent == Some(a) {
                exchange_join(vm, a, Some(b), window);
                this_joined = Some(b);
            } else {
                exchange_join(vm, a, target_parent, window);
                this_joined = target_parent;
            }
            exchange_join(vm, b, this_parent, window);
            target_joined = this_parent;
            for c in &a_kids { exchange_join(vm, *c, Some(b), window); }
            for c in &b_kids { exchange_join(vm, *c, Some(a), window); }
            if sa.absolute_order_mode && sb.absolute_order_mode {
                for (c, o) in a_kids.iter().zip(a_orders.iter()) {
                    let _ = set_layer_absolute_index(vm, *c, *o);
                }
                for (c, o) in b_kids.iter().zip(b_orders.iter()) {
                    let _ = set_layer_absolute_index(vm, *c, *o);
                }
            }
        }
        if tc != b {
            exchange_join(vm, tc, Some(b), window);
        }
    } else if !keep_children {
        exchange_join(vm, a, target_parent, window);
        this_joined = target_parent;
        exchange_join(vm, b, this_parent, window);
        target_joined = this_parent;
    } else {
        let a_kids = vm.native_state::<LayerState>(a).map(|s| s.children.clone()).unwrap_or_default();
        let b_kids = vm.native_state::<LayerState>(b).map(|s| s.children.clone()).unwrap_or_default();
        let a_orders: Vec<i64> = a_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
        let b_orders: Vec<i64> = b_kids.iter().map(|c| layer_absolute_index(vm, *c)).collect();
        for c in &a_kids { exchange_part(vm, *c); }
        for c in &b_kids { exchange_part(vm, *c); }
        exchange_join(vm, a, target_parent, window);
        this_joined = target_parent;
        exchange_join(vm, b, this_parent, window);
        target_joined = this_parent;
        for c in &a_kids { exchange_join(vm, *c, Some(b), window); }
        for c in &b_kids { exchange_join(vm, *c, Some(a), window); }
        if sa.absolute_order_mode && sb.absolute_order_mode {
            for (c, o) in a_kids.iter().zip(a_orders.iter()) {
                let _ = set_layer_absolute_index(vm, *c, *o);
            }
            for (c, o) in b_kids.iter().zip(b_orders.iter()) {
                let _ = set_layer_absolute_index(vm, *c, *o);
            }
        }
    }

    // attach primary (Manager::AttachPrimary sets visible=true and opacity=255)
    if let Some(w) = window {
        if this_primary {
            if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
                ws.primary_layer = Some(b);
            }
            if let Ok(st) = vm.native_state_mut::<LayerState>(b) {
                st.is_primary = true;
                st.visible = true;
                st.opacity = 255;
            }
            if let Ok(st) = vm.native_state_mut::<LayerState>(a) {
                st.is_primary = false;
            }
        }
        if target_primary {
            if let Ok(ws) = vm.native_state_mut::<WindowState>(w) {
                ws.primary_layer = Some(a);
            }
            if let Ok(st) = vm.native_state_mut::<LayerState>(a) {
                st.is_primary = true;
                st.visible = true;
                st.opacity = 255;
            }
            if let Ok(st) = vm.native_state_mut::<LayerState>(b) {
                st.is_primary = false;
            }
        }
    }

    // reset order index
    let same_parent_relative = target_joined == this_joined
        && target_joined.is_some()
        && target_parent_absolute == this_parent_absolute
        && !target_parent_absolute
        && target_joined
            .map(|pid| layer_order_mode(vm, pid) == target_parent_absolute)
            .unwrap_or(false)
        && this_joined
            .map(|pid| layer_order_mode(vm, pid) == this_parent_absolute)
            .unwrap_or(false);
    if same_parent_relative {
        if this_index < target_index {
            let _ = set_layer_order_index(vm, b, this_index);
            let _ = set_layer_order_index(vm, a, target_index);
        } else {
            let _ = set_layer_order_index(vm, a, target_index);
            let _ = set_layer_order_index(vm, b, this_index);
        }
    } else {
        if let Some(pid) = target_joined {
            if layer_order_mode(vm, pid) == target_parent_absolute {
                if target_parent_absolute {
                    let _ = set_layer_absolute_index(vm, b, target_index);
                } else {
                    let _ = set_layer_order_index(vm, b, target_index);
                }
            }
        }
        if let Some(pid) = this_joined {
            if layer_order_mode(vm, pid) == this_parent_absolute {
                if this_parent_absolute {
                    let _ = set_layer_absolute_index(vm, a, this_index);
                } else {
                    let _ = set_layer_order_index(vm, a, this_index);
                }
            }
        }
    }
}

pub fn complete_transition(vm: &mut Vm, this: ObjId, _now: i64) -> Result<(), TjsThrow> {
    let tr = {
        let st = vm.native_state_mut::<LayerState>(this)?;
        let taken = st.transition.take();
        st.transition_active = false;
        taken
    };
    let Some(tr) = tr else {
        return Ok(());
    };
    let src = tr.src;
    let src_alive = vm
        .arena
        .get(src)
        .map(|o| !o.invalidated)
        .unwrap_or(false);
    if src_alive {
        if tr.exchange {
            let (tl, tt, tv) = {
                let st = vm.native_state::<LayerState>(this)?;
                (st.left, st.top, st.visible)
            };
            let (sl, stt, sv) = {
                let s = vm.native_state::<LayerState>(src)?;
                (s.left, s.top, s.visible)
            };
            exchange_layers(vm, this, src, !tr.with_children);
            {
                let st = vm.native_state_mut::<LayerState>(this)?;
                st.left = sl;
                st.top = stt;
                st.visible = sv;
            }
            {
                let s = vm.native_state_mut::<LayerState>(src)?;
                s.left = tl;
                s.top = tt;
                s.visible = tv;
            }
        }
        let dest_val = Value::Object(tr.dest_obj);
        let src_val = match tr.src_obj {
            Some(o) if vm.arena.get(o).map(|x| !x.invalidated).unwrap_or(false) => Value::Object(o),
            _ => Value::Void,
        };
        let _ = vm.call_method(
            Value::Object(this),
            "onTransitionCompleted",
            vec![dest_val, src_val],
        )?;
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(())
}

pub fn poll_transitions(vm: &mut Vm, now: i64) -> Result<bool, TjsThrow> {
    let ids: Vec<ObjId> = match host_handle(vm) {
        Some(h) => h.borrow().layers.clone(),
        None => return Ok(false),
    };
    let mut active = false;
    let mut completed: Vec<ObjId> = Vec::new();
    let mut callbacks: Vec<(Value, i64)> = Vec::new();
    for id in ids {
        let st = match vm.native_state_mut::<LayerState>(id) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let Some(tr) = st.transition.as_mut() else {
            continue;
        };
        if !tr.active {
            continue;
        }
        active = true;
        if !tr.self_update {
            let elapsed = (now - tr.start_tick).max(0);
            let phase = ((elapsed * tr.phase_max) / tr.time_ms.max(1)).min(tr.phase_max);
            tr.phase = phase;
            tr.elapsed_ms = elapsed;
        } else {
            tr.elapsed_ms = tr.phase * tr.time_ms / tr.phase_max.max(1);
        }
        if let Some(cb) = tr.tick_callback.clone() {
            callbacks.push((cb, tr.phase));
        }
        if tr.phase >= tr.phase_max && !tr.self_update {
            completed.push(id);
        }
    }
    for (cb, phase) in callbacks {
        let _ = vm.call_value(cb, None, vec![Value::Integer(phase)])?;
    }
    for id in completed {
        complete_transition(vm, id, now)?;
    }
    if active {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().need_render = true;
        }
    }
    Ok(active)
}

/// Called by the engine to keep track of mouse enter/leave (kept for app).
pub fn hover_check(vm: &mut Vm, win: ObjId, x: i64, y: i64) -> Option<ObjId> {
    layer_at(vm, win, x, y)
}

/// Render the composited (cached) image of a layer including its children.
/// Returns (rgba pixels, width, height).
pub fn render_layer_image(vm: &Vm, id: ObjId) -> Option<(Vec<u8>, i64, i64)> {
    let c = render_cache_raw(vm, id, true, false)?;
    Some((c.px, c.w as i64, c.h as i64))
}
