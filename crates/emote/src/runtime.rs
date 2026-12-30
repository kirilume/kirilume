//! Shared E-mote runtime core (`engine/common/emote/emote_runtime.*`).
//!
//! Safe Rust port of the node-reference / pose-solving / control / physics
//! runtime shared by the krkr emote player and other hosts.

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::rc::Rc;

use crate::file::*;
use crate::geometry::*;
use crate::math::*;
use crate::physics::{emote_reset_physics_from_file, PhysicsSimulation};

// ---------------------------------------------------------------------------
// Render host interface
// ---------------------------------------------------------------------------

/// Target handle convention: `TARGET_MAIN` is the caller's draw target;
/// `MASK_TARGET_BASE..MASK_TARGET_BASE+MASK_SLOT_COUNT-1` are host-owned
/// alpha mask buffers reused within one draw call.
pub const TARGET_MAIN: usize = 0;
pub const MASK_TARGET_BASE: usize = 1;
pub const MASK_SLOT_COUNT: usize = 3;

pub trait EmoteRenderHost {
    fn icon_texture(
        &mut self,
        file: &EmoteFile,
        source_idx: usize,
        icon_idx: usize,
    ) -> Option<usize>;
    fn set_target(&mut self, target: usize);
    fn set_mask(&mut self, mask: Option<usize>);
    fn set_blend(
        &mut self,
        blend_mode: i32,
        opacity: f32,
        uniform_color: Option<[f32; 4]>,
        color_modulation: [f32; 4],
    );
    fn draw_mesh(
        &mut self,
        vertices: &[EmoteVertex],
        indices: &[u16],
        texture: usize,
        opacity: f32,
        color_modulation: [f32; 4],
    );
    fn clear_target(&mut self, target: usize);
    fn log(&mut self, _msg: &str) {}
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EmoteLimit {
    pub origin_x: f32,
    pub origin_y: f32,
    pub width: f32,
    pub height: f32,
    pub z_max: f32,
    pub view_w: f32,
    pub view_h: f32,
}

#[derive(Clone, Debug)]
pub struct EmoteRect {
    pub label: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub shape_type: i32,
    pub vertices: Vec<EmoteVertex>,
    pub indices: Vec<u16>,
}

impl EmoteRect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        emote_contains_mesh(&self.vertices, &self.indices, x, y)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MaskSlot {
    pub target: usize,
    pub key: Option<usize>,
}

#[derive(Default)]
pub struct EmoteMaskPool {
    pub slots: Vec<MaskSlot>,
    pub cursor: usize,
    pub empty: Vec<usize>,
}

impl EmoteMaskPool {
    fn ensure_slots(&mut self, minimum: usize) {
        while self.slots.len() < minimum && self.slots.len() < MASK_SLOT_COUNT {
            let idx = self.slots.len();
            self.slots.push(MaskSlot {
                target: MASK_TARGET_BASE + idx,
                key: None,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Control state snapshot
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct EmoteTimelinePlaybackState {
    pub label: String,
    pub flags: i32,
    pub start_tick: f64,
    pub blend: EmoteTween,
    pub stop_when_blended: bool,
    pub initial_variables: HashMap<String, f32>,
}

#[derive(Clone, Debug, Default)]
pub struct EmoteControlState {
    pub tick: f64,
    pub variables: HashMap<String, f32>,
    pub tweens: HashMap<String, EmoteTween>,
    pub timelines: Vec<EmoteTimelinePlaybackState>,
}

#[derive(Clone, Default)]
pub struct EmoteNamedVariable {
    pub value: f64,
    pub present: bool,
}

#[derive(Clone, Default)]
pub struct EmoteParamBinding {
    pub candidates: Vec<String>,
    pub value: f64,
    pub present: bool,
}

struct EyeState {
    label: String,
    begin_frame: f32,
    end_frame: f32,
    blink_frame_count: i32,
    uid_min: i32,
    uid_max: i32,
    has_start: bool,
    is_blinking: bool,
    curr_wait_interval: i32,
    last_tick: f32,
}

// ---------------------------------------------------------------------------
// Pose arena (safe replacement for the C++ NodeRef/MotionRef pointer graph)
// ---------------------------------------------------------------------------

struct StencilScope {
    parent: Option<usize>,
    mask_layers: Vec<usize>,
}

#[derive(Clone)]
struct SubMotionRef {
    file: Rc<EmoteFile>,
    motion_idx: usize,
}

struct MotionInst {
    file: Rc<EmoteFile>,
    motion_idx: usize,
    parent_node: Option<usize>,
    label: String,
    instance_key: u64,
    node_slots: Vec<usize>,
    node_by_index: Vec<Option<usize>>,
    sub_pool: Vec<Option<usize>>,
    sub_refs: Vec<usize>,
    shape_areas: Vec<EmoteRect>,
    shape_nodes: Vec<usize>,
    shapes_built: bool,
    param_bindings: Vec<Option<EmoteParamBinding>>,
    nodes_built: bool,
    /// Resolved stencil mask node indices per type-12 node (static per motion).
    stencil_masks: HashMap<usize, Vec<usize>>,
}

impl MotionInst {
    fn new(
        file: Rc<EmoteFile>,
        motion_idx: usize,
        parent_node: Option<usize>,
        label: String,
    ) -> Self {
        MotionInst {
            file,
            motion_idx,
            parent_node,
            label,
            instance_key: 0,
            node_slots: Vec::new(),
            node_by_index: Vec::new(),
            sub_pool: Vec::new(),
            sub_refs: Vec::new(),
            shape_areas: Vec::new(),
            shape_nodes: Vec::new(),
            shapes_built: true,
            param_bindings: Vec::new(),
            nodes_built: false,
            stencil_masks: HashMap::new(),
        }
    }
}

struct NodeRef {
    motion_inst: usize,
    node_idx: usize,
    // --- derived render-method chain (parent chain + own frame) ---
    parent_nid: Option<usize>,
    has_own: bool,
    own: EmoteRenderMethod,
    z_sum: f32,
    total_opa: f32,
    last_stencil: Option<usize>,
    last_type: i32,
    chain_len: u16,
    // --- per-frame node state ---
    has_current_sub: bool,
    current_sub: Option<SubMotionRef>,
    current_sub_inst: Option<usize>,
    // resolved icon (source index, icon index) within the node's motion file
    ic: Option<(usize, usize)>,
    ic_texture: Option<usize>,
    origin_x: f32,
    origin_y: f32,
    width: f32,
    height: f32,
    is_need_draw: bool,
    is_icon: bool,
    was_drawn: bool,
    is_layout: bool,
    is_shape: bool,
    frame_idx: Option<usize>,
    next_frame_idx: Option<usize>,
    curr_tick: f32,
    curr_bm: i8,
    curr_coordx: f32,
    curr_coordy: f32,
    curr_coordz: f32,
    curr_opa: f32,
    curr_angle: f32,
    curr_sx: f32,
    curr_sy: f32,
    curr_zx: f32,
    curr_zy: f32,
    curr_ox: f32,
    curr_oy: f32,
    curr_time_offset: f32,
    is_need_bp: bool,
    curr_bp: [f32; 32],
    mesh_vertices: Vec<EmoteVertex>,
    mesh_indices: Vec<u16>,
}

impl NodeRef {
    fn new(motion_inst: usize, node_idx: usize) -> Self {
        NodeRef {
            motion_inst,
            node_idx,
            parent_nid: None,
            has_own: false,
            own: EmoteRenderMethod::default(),
            z_sum: 0.0,
            total_opa: 1.0,
            last_stencil: None,
            last_type: 0,
            chain_len: 0,
            has_current_sub: false,
            current_sub: None,
            current_sub_inst: None,
            ic: None,
            ic_texture: None,
            origin_x: 0.0,
            origin_y: 0.0,
            width: 0.0,
            height: 0.0,
            is_need_draw: false,
            is_icon: false,
            was_drawn: false,
            is_layout: false,
            is_shape: false,
            frame_idx: None,
            next_frame_idx: None,
            curr_tick: 0.0,
            curr_bm: 0,
            curr_coordx: 0.0,
            curr_coordy: 0.0,
            curr_coordz: 0.0,
            curr_opa: 1.0,
            curr_angle: 0.0,
            curr_sx: 0.0,
            curr_sy: 0.0,
            curr_zx: 0.0,
            curr_zy: 0.0,
            curr_ox: 0.0,
            curr_oy: 0.0,
            curr_time_offset: 0.0,
            is_need_bp: false,
            curr_bp: [0.0; 32],
            mesh_vertices: Vec::new(),
            mesh_indices: Vec::new(),
        }
    }

    /// Reset the per-frame state while keeping allocated buffer capacity.
    fn reset_frame(&mut self, motion_inst: usize, node_idx: usize) {
        self.motion_inst = motion_inst;
        self.node_idx = node_idx;
        self.parent_nid = None;
        self.has_own = false;
        self.z_sum = 0.0;
        self.total_opa = 1.0;
        self.last_stencil = None;
        self.last_type = 0;
        self.chain_len = 0;
        self.has_current_sub = false;
        self.current_sub = None;
        self.current_sub_inst = None;
        self.ic = None;
        self.ic_texture = None;
        self.origin_x = 0.0;
        self.origin_y = 0.0;
        self.width = 0.0;
        self.height = 0.0;
        self.is_need_draw = false;
        self.is_icon = false;
        self.was_drawn = false;
        self.is_layout = false;
        self.is_shape = false;
        self.frame_idx = None;
        self.next_frame_idx = None;
        self.curr_tick = 0.0;
        self.curr_bm = 0;
        self.curr_coordx = 0.0;
        self.curr_coordy = 0.0;
        self.curr_coordz = 0.0;
        self.curr_opa = 1.0;
        self.curr_angle = 0.0;
        self.curr_sx = 0.0;
        self.curr_sy = 0.0;
        self.curr_zx = 0.0;
        self.curr_zy = 0.0;
        self.curr_ox = 0.0;
        self.curr_oy = 0.0;
        self.curr_time_offset = 0.0;
        self.is_need_bp = false;
        self.mesh_vertices.clear();
        self.mesh_indices.clear();
    }
}

#[derive(Default)]
struct PoseArena {
    motions: Vec<MotionInst>,
    nodes: Vec<NodeRef>,
    scopes: Vec<StencilScope>,
    root_motion: Option<usize>,
    root_method: EmoteRenderMethod,
    root_opa: f32,
    root_last_type: i32,
    root_last_stencil: Option<usize>,
    chain_buf: Vec<EmoteRenderMethod>,
    geom_buf: Vec<EmoteRenderMethod>,
    draw_stack: Vec<usize>,
    draw_list: Vec<usize>,
    view_w: f32,
    view_h: f32,
}

impl PoseArena {
    fn alloc_scope(&mut self, scope: StencilScope) -> usize {
        self.scopes.push(scope);
        self.scopes.len()
    }

    /// Build pending shape hit-test meshes for the current pose on demand.
    fn ensure_shapes(&mut self) {
        let n_motions = self.motions.len();
        for mi in 0..n_motions {
            if self.motions[mi].shapes_built {
                continue;
            }
            self.motions[mi].shapes_built = true;
            let nodes = std::mem::take(&mut self.motions[mi].shape_nodes);
            if nodes.is_empty() {
                continue;
            }
            let file = self.motions[mi].file.clone();
            let motion_idx = self.motions[mi].motion_idx;
            let Some(motion) = file.motions.get(motion_idx) else {
                continue;
            };
            for nid in nodes {
                let (chain_len, frame_idx, node_idx) = match self.nodes.get(nid) {
                    Some(nd) => (nd.chain_len, nd.frame_idx, nd.node_idx),
                    None => continue,
                };
                if chain_len == 0 {
                    continue;
                }
                let Some(node_meta) = motion.nodes.get(node_idx) else {
                    continue;
                };
                if node_meta.removed {
                    continue;
                }
                let Some(frame) = frame_idx.and_then(|i| node_meta.frames.get(i)) else {
                    continue;
                };
                let shape_type = frame.shape_type;
                let mut chain_buf = std::mem::take(&mut self.chain_buf);
                materialize_chain(self, nid, &mut chain_buf);
                let mut area = EmoteRect {
                    label: node_meta.label.clone(),
                    left: 0.0,
                    top: 0.0,
                    width: 0.0,
                    height: 0.0,
                    shape_type,
                    vertices: Vec::new(),
                    indices: Vec::new(),
                };
                emote_build_shape_mesh(
                    &chain_buf,
                    shape_type,
                    &mut area.vertices,
                    &mut area.indices,
                );
                let vw = if self.view_w > 0.0 {
                    self.view_w
                } else {
                    chain_buf.first().map(|m| m.width).unwrap_or(0.0)
                };
                let vh = if self.view_h > 0.0 {
                    self.view_h
                } else {
                    chain_buf.first().map(|m| m.height).unwrap_or(0.0)
                };
                self.chain_buf = chain_buf;
                if let Some(v0) = area.vertices.first() {
                    let mut min_x = v0.x;
                    let mut max_x = v0.x;
                    let mut min_y = v0.y;
                    let mut max_y = v0.y;
                    for v in &area.vertices {
                        min_x = min_x.min(v.x);
                        max_x = max_x.max(v.x);
                        min_y = min_y.min(v.y);
                        max_y = max_y.max(v.y);
                    }
                    area.left = (min_x + 1.0) * 0.5 * vw;
                    area.top = (min_y + 1.0) * 0.5 * vh;
                    area.width = (max_x - min_x) * 0.5 * vw;
                    area.height = (max_y - min_y) * 0.5 * vh;
                }
                self.motions[mi].shape_areas.push(area);
            }
        }
    }
}

fn mix_clock_key(h: u64, v: u64) -> u64 {
    h ^ (v
        .wrapping_add(0x9e3779b97f4a7c15)
        .wrapping_add(h << 6)
        .wrapping_add(h >> 2))
}

fn control_key(name: &str) -> String {
    clean_name(name)
}

fn frame_opa(frame: &EmoteFrame, motion_file: bool) -> f64 {
    if !frame.has_opa {
        return 1.0;
    }
    if motion_file {
        frame.opa_raw / 255.0
    } else {
        frame.opa_raw
    }
}

fn adaptive_mesh_division(icon_w: f64, icon_h: f64) -> i32 {
    let diag = (icon_w * icon_w + icon_h * icon_h).sqrt();
    let d = (diag / 90.0).round() as i32;
    d.clamp(6, 18)
}




#[derive(Clone, Default)]
struct MotionLocation {
    file: Option<Rc<EmoteFile>>,
    motion_idx: Option<usize>,
}

struct PlayingTimeline {
    file: Rc<EmoteFile>,
    timeline_idx: usize,
    start_tick: f64,
    flags: i32,
    initial_variables: HashMap<String, f32>,
    blend: EmoteTween,
    stop_when_blended: bool,
}

// ---------------------------------------------------------------------------
// EmoteEngine
// ---------------------------------------------------------------------------

pub struct EmoteEngine {
    pub main_file: Option<Rc<EmoteFile>>,
    pub main_motion: Option<(Rc<EmoteFile>, usize)>,
    pub attach: Vec<Rc<EmoteFile>>,

    pub control_tick: f64,
    base_variables: HashMap<String, f32>,
    control_variables: HashMap<String, f32>,
    vars_version: u64,
    last_set_values: HashMap<String, f32>,
    variable_tweens: HashMap<String, EmoteTween>,
    eyes: Vec<EyeState>,
    rng_state: u64,
    motion_parameter_cache: HashMap<(u64, usize), HashMap<String, f32>>,
    var_cache: HashMap<String, EmoteNamedVariable>,

    pub physics: PhysicsSimulation,
    pub sampling_physics: bool,
    pub adaptive_mesh_fallback: bool,
    pub pending_motion_frames: f64,
    pub sub_motion_delta: f64,
    pub motion_file_timing: bool,
    clock_main_motion: Option<(u64, usize)>,
    last_motion_tick: f32,
    has_last_motion_tick: bool,
    sub_clocks: HashMap<u64, f64>,
    sub_clocks_next: HashMap<u64, f64>,

    curr_timeline: Vec<PlayingTimeline>,
    pose: PoseArena,
    physics_pose: PoseArena,
    motion_lookup_cache: HashMap<String, MotionLocation>,
    motion_lookup_sig: u64,
}

impl Default for EmoteEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl EmoteEngine {
    pub fn new() -> Self {
        EmoteEngine {
            main_file: None,
            main_motion: None,
            attach: Vec::new(),
            control_tick: 0.0,
            base_variables: HashMap::new(),
            control_variables: HashMap::new(),
            vars_version: 0,
            last_set_values: HashMap::new(),
            variable_tweens: HashMap::new(),
            eyes: Vec::new(),
            rng_state: 0x1234_5678_9abc_def0,
            motion_parameter_cache: HashMap::new(),
            var_cache: HashMap::new(),
            physics: PhysicsSimulation::new(),
            sampling_physics: false,
            adaptive_mesh_fallback: false,
            pending_motion_frames: 0.0,
            sub_motion_delta: 0.0,
            motion_file_timing: false,
            clock_main_motion: None,
            last_motion_tick: 0.0,
            has_last_motion_tick: false,
            sub_clocks: HashMap::new(),
            sub_clocks_next: HashMap::new(),
            curr_timeline: Vec::new(),
            pose: PoseArena::default(),
            physics_pose: PoseArena::default(),
            motion_lookup_cache: HashMap::new(),
            motion_lookup_sig: 0,
        }
    }

    pub fn reset(&mut self) {
        self.control_tick = 0.0;
        self.curr_timeline.clear();
        self.base_variables.clear();
        self.control_variables.clear();
        self.variable_tweens.clear();
        self.reset_named_variables();
        self.eyes.clear();
        let Some(main) = self.main_file.clone() else {
            return;
        };
        for name in &main.variable_names {
            let v = main.variable_defaults.get(name).copied().unwrap_or(0.0) as f32;
            self.base_variables.insert(name.clone(), v);
        }
        self.control_variables = self.base_variables.clone();
        for ec in &main.eye_controls {
            if !ec.enabled || !ec.blink_enabled {
                continue;
            }
            self.eyes.push(EyeState {
                label: ec.label.clone(),
                begin_frame: ec.begin_frame as f32,
                end_frame: if ec.has_end_frame {
                    ec.end_frame as f32
                } else {
                    ec.begin_frame as f32
                },
                blink_frame_count: ec.blink_frame_count as i32,
                uid_min: ec.blink_interval_min as i32,
                uid_max: ec.blink_interval_max as i32,
                has_start: false,
                is_blinking: false,
                curr_wait_interval: -1,
                last_tick: 0.0,
            });
        }
        emote_reset_physics_from_file(&mut self.physics, &main);
    }

    pub fn clear_emote_files(&mut self) {
        self.attach.clear();
    }

    pub fn add_emote_file(&mut self, file: Rc<EmoteFile>) {
        if let Some(main) = &self.main_file {
            if Rc::ptr_eq(main, &file) {
                return;
            }
        }
        if !self.attach.iter().any(|f| Rc::ptr_eq(f, &file)) {
            self.attach.push(file);
        }
    }

    pub fn files(&self) -> Vec<Rc<EmoteFile>> {
        let mut out = Vec::new();
        if let Some(m) = &self.main_file {
            out.push(m.clone());
        }
        for a in &self.attach {
            if !out.iter().any(|f| Rc::ptr_eq(f, a)) {
                out.push(a.clone());
            }
        }
        out
    }

    fn group_find_motion(&self, object: &str, motion: &str) -> Option<(Rc<EmoteFile>, usize)> {
        for f in self.files() {
            let idx = f.find_motion(object, motion);
            if idx >= 0 && (idx as usize) < f.motions.len() {
                return Some((f, idx as usize));
            }
        }
        None
    }

    fn group_find_motion_by_path(&self, path: &str) -> Option<(Rc<EmoteFile>, usize)> {
        let clean = clean_name(path);
        if !clean.starts_with("motion/") {
            return None;
        }
        let rest = &clean[7..];
        let slash = rest.find('/')?;
        let object = &rest[..slash];
        let mrest = &rest[slash + 1..];
        let motion = match mrest.find('/') {
            Some(e) => &mrest[..e],
            None => mrest,
        };
        self.group_find_motion(object, motion)
    }

    fn findmotion_by_name(&self, name: &str) -> MotionLocation {
        let key = control_key(name);
        if let Some((file, motion_idx)) = self.group_find_motion_by_path(&key) {
            return MotionLocation {
                file: Some(file),
                motion_idx: Some(motion_idx),
            };
        }
        MotionLocation::default()
    }

    fn files_signature(&self) -> u64 {
        let mut h = 0u64;
        if let Some(m) = &self.main_file {
            h = mix_clock_key(h, m.uid());
        }
        h = mix_clock_key(h, self.attach.len() as u64);
        for a in &self.attach {
            h = mix_clock_key(h, a.uid());
        }
        h
    }

    /// Resolve a frame's sub-motion path with a per-file-set cache. Sub-motion
    /// paths are static strings, so repeated lookups (every frame, every node)
    /// avoid re-cleaning names and scanning the file's motion table.
    fn lookup_sub_motion(&mut self, path: &str) -> Option<SubMotionRef> {
        let sig = self.files_signature();
        if sig != self.motion_lookup_sig {
            self.motion_lookup_sig = sig;
            self.motion_lookup_cache.clear();
        }
        if let Some(loc) = self.motion_lookup_cache.get(path) {
            return match (&loc.file, loc.motion_idx) {
                (Some(f), Some(mi)) => Some(SubMotionRef {
                    file: f.clone(),
                    motion_idx: mi,
                }),
                _ => None,
            };
        }
        let loc = self.findmotion_by_name(path);
        let result = match (&loc.file, loc.motion_idx) {
            (Some(f), Some(mi)) => Some(SubMotionRef {
                file: f.clone(),
                motion_idx: mi,
            }),
            _ => None,
        };
        self.motion_lookup_cache.insert(path.to_string(), loc);
        result
    }

    fn find_timeline_owned(&self, name: &str) -> Option<(Rc<EmoteFile>, usize)> {
        let wanted = control_key(name);
        let main = self.main_file.as_ref()?;
        for f in self.files() {
            for (i, tl) in f.timelines.iter().enumerate() {
                if clean_name(&tl.label) == wanted {
                    return Some((f.clone(), i));
                }
            }
        }
        let _ = main;
        None
    }

    pub fn get_z_max(&self) -> f32 {
        let mut r = 0.0f32;
        for f in self.files() {
            if f.z_max > r {
                r = f.z_max;
            }
        }
        r
    }

    fn control_variable(&self, name: &str) -> Option<f32> {
        self.control_variables.get(clean_name_str(name)).copied()
    }

    pub fn reset_named_variables(&mut self) {
        for v in self.var_cache.values_mut() {
            v.value = 0.0;
            v.present = false;
        }
    }

    pub fn set_named_variable(&mut self, key: &str, value: f64) {
        let slot = self.var_cache.entry(key.to_string()).or_default();
        slot.value = value;
        slot.present = true;
    }

    fn get_tick_by_name(&self, name: &str) -> Option<f64> {
        self.var_cache
            .get(clean_name_str(name))
            .filter(|v| v.present)
            .map(|v| v.value)
    }

    fn motion_parameters_mut(
        &mut self,
        file_uid: u64,
        motion_idx: usize,
    ) -> &mut HashMap<String, f32> {
        self.motion_parameter_cache
            .entry((file_uid, motion_idx))
            .or_default()
    }

    fn find_motion_parameters(
        &self,
        file_uid: u64,
        motion_idx: usize,
    ) -> Option<&HashMap<String, f32>> {
        self.motion_parameter_cache.get(&(file_uid, motion_idx))
    }

    pub fn capture_controls(&self) -> EmoteControlState {
        let mut state = EmoteControlState {
            tick: self.control_tick,
            variables: self.base_variables.clone(),
            tweens: self.variable_tweens.clone(),
            timelines: Vec::new(),
        };
        for p in &self.curr_timeline {
            let label = p
                .file
                .timelines
                .get(p.timeline_idx)
                .map(|t| t.label.clone())
                .unwrap_or_default();
            state.timelines.push(EmoteTimelinePlaybackState {
                label,
                flags: p.flags,
                start_tick: p.start_tick,
                blend: p.blend.clone(),
                stop_when_blended: p.stop_when_blended,
                initial_variables: p.initial_variables.clone(),
            });
        }
        state
    }

    pub fn restore_controls(&mut self, state: &EmoteControlState) {
        let tick = state.tick;
        if !tick.is_finite() || tick < 0.0 {
            return;
        }
        self.curr_timeline.clear();
        self.variable_tweens.clear();
        self.reset_named_variables();
        self.base_variables.clear();
        if let Some(main) = self.main_file.clone() {
            for name in &main.variable_names {
                let v = main.variable_defaults.get(name).copied().unwrap_or(0.0) as f32;
                self.base_variables.insert(name.clone(), v);
            }
        }
        self.control_tick = tick;
        for (k, v) in &state.variables {
            self.base_variables.insert(k.clone(), *v);
        }
        self.control_variables = self.base_variables.clone();
        for (k, tw) in &state.tweens {
            self.variable_tweens.insert(k.clone(), tw.clone());
            self.set_named_variable(k, tw.to);
        }
        for item in &state.timelines {
            let before = self.curr_timeline.len();
            self.start_timeline(item.start_tick as f32, &item.label, item.flags);
            if self.curr_timeline.len() == before {
                continue;
            }
            if let Some(p) = self.curr_timeline.last_mut() {
                p.blend = item.blend.clone();
                p.stop_when_blended = item.stop_when_blended;
                for (k, v) in &item.initial_variables {
                    p.initial_variables.insert(k.clone(), *v);
                }
            }
        }
        self.update_timeline_control(tick as f32);
    }

    // -------- eyes --------

    pub fn update_eye_control(&mut self, tick: f32) {
        let mut rng = self.rng_state;
        let mut changed = false;
        for eye in self.eyes.iter_mut() {
            let key = control_key(&eye.label);
            if !eye.has_start {
                eye.has_start = true;
                eye.last_tick = tick;
            }
            if eye.curr_wait_interval < 0 {
                let min = eye.uid_min;
                let max = eye.uid_max;
                let span = (max - min + 1).max(1) as u32;
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                eye.curr_wait_interval = min + ((rng >> 16) % span as u64) as i32;
            }
            let current = self
                .control_variables
                .get(&key)
                .copied()
                .unwrap_or(eye.begin_frame);
            if !eye.is_blinking {
                if tick - eye.last_tick < eye.curr_wait_interval as f32 {
                    continue;
                }
                if current > eye.end_frame {
                    continue;
                }
                eye.is_blinking = true;
                eye.last_tick = tick;
            }
            let elapsed = tick - eye.last_tick;
            if eye.blink_frame_count <= 0 || elapsed >= eye.blink_frame_count as f32 {
                eye.is_blinking = false;
                eye.curr_wait_interval = -1;
                eye.last_tick = tick;
                continue;
            }
            let phase = (elapsed / eye.blink_frame_count as f32).clamp(0.0, 1.0);
            let mut ratio = if phase <= 0.33 {
                phase / 0.33
            } else if phase <= 0.67 {
                1.0
            } else {
                (1.0 - phase) / 0.33
            };
            ratio = ratio * ratio * (3.0 - 2.0 * ratio);
            if current <= eye.end_frame {
                let v = (current + (eye.end_frame - current) * ratio) as f32;
                if self
                    .control_variables
                    .get(&key)
                    .map(|old| old.to_bits() != v.to_bits())
                    .unwrap_or(true)
                {
                    self.control_variables.insert(key, v);
                    changed = true;
                }
            }
        }
        self.rng_state = rng;
        if changed {
            self.vars_version = self.vars_version.wrapping_add(1);
        }
    }

    // -------- timelines --------

    pub fn start_timeline(&mut self, tick: f32, name: &str, flags: i32) {
        if self.main_file.is_none() {
            return;
        }
        let Some((file, ti)) = self.find_timeline_owned(name) else {
            return;
        };
        self.stop_timeline(name);
        let diff = file.timelines[ti].diff != 0;
        let mut playing_flags = flags | 1 | if diff { 2 } else { 0 };
        let initial_variables = if playing_flags & 2 == 0 {
            self.base_variables.clone()
        } else {
            HashMap::new()
        };
        if diff {
            playing_flags |= 2;
        }
        self.curr_timeline.push(PlayingTimeline {
            file,
            timeline_idx: ti,
            start_tick: tick as f64,
            flags: playing_flags,
            initial_variables,
            blend: EmoteTween {
                from: 1.0,
                to: 1.0,
                start: 0.0,
                duration: 0.0,
                easing: 0.0,
            },
            stop_when_blended: false,
        });
    }

    pub fn stop_timeline(&mut self, name: &str) {
        let key = control_key(name);
        self.curr_timeline.retain(|p| {
            if key.is_empty() {
                return false;
            }
            let label = p
                .file
                .timelines
                .get(p.timeline_idx)
                .map(|t| clean_name(&t.label))
                .unwrap_or_default();
            label != key
        });
    }

    pub fn check_timeline(&self, name: &str) -> bool {
        let key = control_key(name);
        self.curr_timeline.iter().any(|p| {
            if key.is_empty() {
                return true;
            }
            p.file
                .timelines
                .get(p.timeline_idx)
                .map(|t| clean_name(&t.label) == key)
                .unwrap_or(false)
        })
    }

    pub fn blend_timeline(
        &mut self,
        name: &str,
        ratio: f64,
        time: f64,
        easing: f64,
        stop_when_done: bool,
    ) {
        let key = control_key(name);
        let tick = self.control_tick;
        for p in self.curr_timeline.iter_mut() {
            let label = p
                .file
                .timelines
                .get(p.timeline_idx)
                .map(|t| clean_name(&t.label))
                .unwrap_or_default();
            if label == key {
                let cur = p.blend.value(tick);
                p.blend.set(cur, ratio, tick, time, easing);
                p.stop_when_blended = stop_when_done;
            }
        }
    }

    pub fn update_timeline_control(&mut self, tick: f32) {
        let td = tick as f64;
        let mut changed = false;
        let mut remove_tweens = Vec::new();
        for (k, tw) in self.variable_tweens.iter() {
            let v = tw.value(td) as f32;
            if self
                .base_variables
                .get(k)
                .map(|old| old.to_bits() != v.to_bits())
                .unwrap_or(true)
            {
                self.base_variables.insert(k.clone(), v);
                changed = true;
            }
            if tw.done(td) {
                remove_tweens.push(k.clone());
            }
        }
        for k in remove_tweens {
            self.variable_tweens.remove(&k);
        }
        self.control_variables = self.base_variables.clone();
        let instant: Vec<String> = self
            .main_file
            .as_ref()
            .map(|m| m.instant_variables.clone())
            .unwrap_or_default();
        for difference in 0..2 {
            let timeline_count = self.curr_timeline.len();
            for pi in 0..timeline_count {
                let (file, ti, flags, start_tick, blend, initial) = {
                    let p = &self.curr_timeline[pi];
                    (
                        p.file.clone(),
                        p.timeline_idx,
                        p.flags,
                        p.start_tick,
                        p.blend.clone(),
                        p.initial_variables.clone(),
                    )
                };
                if ((flags & 2) != 0) != (difference != 0) {
                    continue;
                }
                let timeline = &file.timelines[ti];
                let mut local = (td - start_tick).max(0.0);
                if timeline.loop_begin >= 0
                    && timeline.loop_end > timeline.loop_begin
                    && local >= timeline.loop_end as f64
                {
                    let span = (timeline.loop_end - timeline.loop_begin) as f64;
                    local = timeline.loop_begin as f64 + (local - timeline.loop_begin as f64) % span;
                } else {
                    let last_time = emote_timeline_last_time(timeline);
                    if last_time >= 0 {
                        local = local.min(last_time as f64);
                    }
                }
                let ratio = blend.value(td);
                for variable in &timeline.variables {
                    let key = control_key(&variable.label);
                    let initial_v = initial.get(&key).copied().unwrap_or(0.0) as f64;
                    let immediate = instant.iter().any(|x| x == &key);
                    let mut value = 0.0;
                    if !emote_sample_timeline(variable, local, initial_v, immediate, &mut value) {
                        continue;
                    }
                    let out = self.control_variables.entry(key).or_insert(0.0);
                    let cur = *out as f64;
                    let next = if difference != 0 {
                        cur + value * ratio
                    } else {
                        cur + (value - cur) * ratio
                    };
                    let next32 = next as f32;
                    if out.to_bits() != next32.to_bits() {
                        *out = next32;
                        changed = true;
                    }
                }
            }
        }
        let mut remove = Vec::new();
        for (pi, p) in self.curr_timeline.iter().enumerate() {
            let timeline = match p.file.timelines.get(p.timeline_idx) {
                Some(t) => t,
                None => continue,
            };
            let looping = timeline.loop_begin >= 0 && timeline.loop_end > timeline.loop_begin;
            let last_time = emote_timeline_last_time(timeline);
            let finished =
                !looping && last_time >= 0 && (td - p.start_tick) >= last_time as f64;
            if finished && (p.flags & 2) == 0 {
                for variable in &timeline.variables {
                    let key = control_key(&variable.label);
                    let initial_v = p
                        .initial_variables
                        .get(&key)
                        .copied()
                        .unwrap_or(0.0) as f64;
                    let immediate = instant.iter().any(|x| x == &key);
                    let mut value = 0.0;
                    if emote_sample_timeline(
                        variable,
                        last_time as f64,
                        initial_v,
                        immediate,
                        &mut value,
                    ) {
                        let base = self.base_variables.entry(key).or_insert(0.0);
                        let cur = *base as f64;
                        let next32 = (cur + (value - cur) * p.blend.value(td)) as f32;
                        if base.to_bits() != next32.to_bits() {
                            *base = next32;
                            changed = true;
                        }
                    }
                }
            }
            if finished || (p.stop_when_blended && p.blend.done(td)) {
                remove.push(pi);
            }
        }
        for pi in remove.into_iter().rev() {
            self.curr_timeline.remove(pi);
        }
        if changed {
            self.vars_version = self.vars_version.wrapping_add(1);
        }
    }

    pub fn controls_animating(&self) -> bool {
        if !self.variable_tweens.is_empty() {
            return true;
        }
        self.curr_timeline.iter().any(|p| {
            !p.blend.done(self.control_tick)
                || (!(p.flags & 2 != 0)
                    && p.file
                        .timelines
                        .get(p.timeline_idx)
                        .map(|t| emote_timeline_last_time(t) >= 0)
                        .unwrap_or(false))
        })
    }

    pub fn skip_controls(&mut self) {
        for tw in self.variable_tweens.values_mut() {
            tw.duration = 0.0;
        }
        for p in self.curr_timeline.iter_mut() {
            p.blend.duration = 0.0;
        }
        let tick = self.control_tick as f32;
        self.update_timeline_control(tick);
    }

    pub fn playing_timeline_info(&self) -> Vec<(String, i32, f64)> {
        self.curr_timeline
            .iter()
            .map(|p| {
                (
                    p.file
                        .timelines
                        .get(p.timeline_idx)
                        .map(|t| t.label.clone())
                        .unwrap_or_default(),
                    p.flags,
                    p.blend.value(self.control_tick),
                )
            })
            .collect()
    }

    // -------- variables --------

    pub fn set_variable(&mut self, name: &str, value: f64, time: f64, easing: f64) {
        if !value.is_finite() {
            return;
        }
        let key = control_key(name);
        let v32 = ((value as f32) * 16.0).round() / 16.0;
        if self.last_set_values.get(&key).copied() != Some(v32) {
            self.last_set_values.insert(key.clone(), v32);
            self.vars_version = self.vars_version.wrapping_add(1);
        }
        if let Some(main) = self.main_file.clone() {
            if !main.is_motion_file {
                for selector in &main.selectors {
                    if control_key(&selector.label) != key {
                        continue;
                    }
                    let index = value as i32;
                    if index >= 0 && (index as usize) < selector.options.len() {
                        for (i, item) in selector.options.iter().enumerate() {
                            self.set_variable(
                                &item.label,
                                if i == index as usize {
                                    item.on_value
                                } else {
                                    item.off_value
                                },
                                time,
                                easing,
                            );
                        }
                    }
                    return;
                }
                let current = self.base_variables.get(&key).copied().unwrap_or(0.0) as f64;
                if time > 0.0 {
                    let tw = self.variable_tweens.entry(key.clone()).or_default();
                    tw.set(current, value, self.control_tick, time, easing);
                } else {
                    self.variable_tweens.remove(&key);
                    self.base_variables.insert(key.clone(), value as f32);
                    self.control_variables.insert(key.clone(), value as f32);
                }
                self.set_named_variable(&key, value);
                return;
            }
        }
        let mut all_files = self.attach.clone();
        if let Some(m) = &self.main_file {
            all_files.push(m.clone());
        }
        let pos = key.find('/');
        for f in &all_files {
            f.set_variable_value(&key, value);
            if pos.is_none() {
                if let Some(targets) = f.find_parameter_motions(&key) {
                    let targets = targets.clone();
                    for midx in targets {
                        if midx >= f.motions.len() {
                            continue;
                        }
                        let uid = f.uid();
                        self.motion_parameters_mut(uid, midx)
                            .insert(key.clone(), value as f32);
                    }
                }
            }
        }
        if let (Some(p), Some(main)) = (pos, self.main_file.clone()) {
            let var_name = key[p + 1..].to_string();
            if let Some(targets) = main.find_object_parameter_motions(&key) {
                let targets = targets.clone();
                for midx in targets {
                    if midx >= main.motions.len() {
                        continue;
                    }
                    let uid = main.uid();
                    self.motion_parameters_mut(uid, midx)
                        .insert(var_name.clone(), value as f32);
                }
            }
        }
        self.set_named_variable(&key, value);
    }

    pub fn get_variable(&self, name: &str) -> f64 {
        let key = control_key(name);
        if let Some(v) = self.base_variables.get(&key) {
            return *v as f64;
        }
        if let Some(v) = self.control_variable(&key) {
            return v as f64;
        }
        if let Some(main) = &self.main_file {
            if main.is_motion_file {
                if let Some(pos) = key.find('/') {
                    let var_name = &key[pos + 1..];
                    if let Some(targets) = main.find_object_parameter_motions(&key) {
                        if let Some(&midx) = targets.first() {
                            if midx < main.motions.len() {
                                if let Some(cache) =
                                    self.find_motion_parameters(main.uid(), midx)
                                {
                                    if let Some(v) = cache.get(var_name) {
                                        return *v as f64;
                                    }
                                }
                            }
                            return 0.0;
                        }
                    }
                } else if let Some(targets) = main.find_parameter_motions(&key) {
                    if let Some(&midx) = targets.first() {
                        if midx < main.motions.len() {
                            if let Some(cache) = self.find_motion_parameters(main.uid(), midx) {
                                if let Some(v) = cache.get(&key) {
                                    return *v as f64;
                                }
                            }
                        }
                        return 0.0;
                    }
                }
            } else {
                let mut v = 0.0f32;
                if main.get_variable_value(&key, &mut v) {
                    return v as f64;
                }
            }
        }
        self.get_tick_by_name(&key).unwrap_or(0.0)
    }

    // -------- motion / clock handling --------

    pub fn advance_motion_time(&mut self, frames: f64) {
        if frames.is_finite() && frames > 0.0 {
            self.pending_motion_frames += frames;
        }
    }

    pub fn reset_motion_clocks(&mut self) {
        self.sub_clocks.clear();
        self.sub_clocks_next.clear();
        self.pending_motion_frames = 0.0;
        self.sub_motion_delta = 0.0;
        self.clock_main_motion = None;
        self.last_motion_tick = 0.0;
        self.has_last_motion_tick = false;
    }

    pub fn set_pose_variables(&mut self, vars: &HashMap<String, f64>) {
        self.base_variables.clear();
        self.control_variables.clear();
        for (name, value) in vars {
            if !value.is_finite() {
                continue;
            }
            let key = control_key(name);
            self.base_variables.insert(key.clone(), *value as f32);
            self.control_variables.insert(key, *value as f32);
        }
        self.vars_version = self.vars_version.wrapping_add(1);
    }

    pub fn progress(
        &mut self,
        tick: f32,
        render_list: &[EmoteRenderMethod],
        lim: EmoteLimit,
    ) {
        std::mem::swap(&mut self.sub_clocks, &mut self.sub_clocks_next);
        self.sub_clocks_next.clear();
        self.motion_file_timing = self
            .main_file
            .as_ref()
            .map(|m| m.is_motion_file)
            .unwrap_or(false);
        let main_key = self
            .main_motion
            .as_ref()
            .map(|(f, i)| (f.uid(), *i));
        if main_key != self.clock_main_motion {
            self.clock_main_motion = main_key;
            self.sub_clocks.clear();
            self.sub_clocks_next.clear();
            self.has_last_motion_tick = false;
        }
        let mut delta = self.pending_motion_frames;
        self.pending_motion_frames = 0.0;
        if self.motion_file_timing {
            if self.has_last_motion_tick {
                let tick_delta = tick as f64 - self.last_motion_tick as f64;
                if tick_delta > delta {
                    delta = tick_delta;
                }
            }
            self.last_motion_tick = tick;
            self.has_last_motion_tick = true;
        }
        self.sub_motion_delta = if delta > 0.0 { delta } else { 0.0 };
        let Some((main_file, main_motion_idx)) = self.main_motion.clone() else {
            return;
        };
        let mut pose = std::mem::take(&mut self.pose);
        let main_changed = match pose.motions.first() {
            Some(m) => !Rc::ptr_eq(&m.file, &main_file) || m.motion_idx != main_motion_idx,
            None => true,
        };
        if main_changed {
            pose.motions.clear();
            pose.nodes.clear();
        }
        pose.scopes.clear();
        pose.view_w = lim.view_w;
        pose.view_h = lim.view_h;
        let root_method = render_list.first().copied().unwrap_or_default();
        pose.root_method = root_method;
        pose.root_opa = root_method.opa;
        pose.root_last_type = root_method.r#type;
        pose.root_last_stencil = root_method.stencil;
        if pose.motions.is_empty() {
            pose.motions.push(MotionInst::new(
                main_file.clone(),
                main_motion_idx,
                None,
                String::new(),
            ));
        }
        let mk = main_key.unwrap_or((0, 0));
        pose.motions[0].instance_key = mix_clock_key(0, ((mk.0 << 32) ^ mk.1 as u64) as u64);
        pose.motions[0].parent_node = None;
        pose.root_motion = Some(0);
        motion_progress(&mut pose, self, 0, tick, None, lim);
        self.pose = pose;
    }

    pub fn draw(
        &mut self,
        host: &mut dyn EmoteRenderHost,
        target: usize,
        lim: EmoteLimit,
        mask_pool: &mut EmoteMaskPool,
    ) {
        let Some(root) = self.pose.root_motion else {
            return;
        };
        motion_draw(&mut self.pose, host, root, target, lim, mask_pool);
    }

    pub fn variables_signature(&self) -> u64 {
        self.vars_version
    }

    pub fn physics_sample(&mut self, tick: f32, root: &EmoteRenderMethod, lim: EmoteLimit) {
        if self.physics.empty() {
            return;
        }
        let Some((main_file, main_motion_idx)) = self.main_motion.clone() else {
            return;
        };
        self.physics.beginAnchors();
        self.sampling_physics = true;
        let mut pose = std::mem::take(&mut self.physics_pose);
        let main_changed = match pose.motions.first() {
            Some(m) => !Rc::ptr_eq(&m.file, &main_file) || m.motion_idx != main_motion_idx,
            None => true,
        };
        if main_changed {
            pose.motions.clear();
            pose.nodes.clear();
        }
        pose.scopes.clear();
        pose.root_method = *root;
        pose.root_opa = root.opa;
        pose.root_last_type = root.r#type;
        pose.root_last_stencil = root.stencil;
        if pose.motions.is_empty() {
            pose.motions.push(MotionInst::new(
                main_file.clone(),
                main_motion_idx,
                None,
                String::new(),
            ));
        }
        pose.motions[0].parent_node = None;
        pose.root_motion = Some(0);
        motion_progress(&mut pose, self, 0, tick, None, lim);
        self.physics_pose = pose;
        self.sampling_physics = false;
    }

    pub fn physics_update(&mut self, frames: f64) {
        let mut writes: Vec<(String, f64)> = Vec::new();
        let empty = self.physics.empty();
        if !empty {
            self.physics.update(frames, |name, value| {
                if !name.is_empty() && value.is_finite() {
                    writes.push((name.to_string(), value));
                }
            });
        }
        for (name, value) in writes {
            let key = control_key(&name);
            let v = value as f32;
            if self
                .control_variables
                .get(&key)
                .map(|old| old.to_bits() != v.to_bits())
                .unwrap_or(true)
            {
                self.control_variables.insert(key, v);
                self.vars_version = self.vars_version.wrapping_add(1);
            }
        }
    }

    pub fn hit_contains(
        &mut self,
        root: usize,
        x: f32,
        y: f32,
        label: Option<&str>,
    ) -> bool {
        self.pose.ensure_shapes();
        self.pose.contains_motion(root, x, y, label)
    }

    pub fn pose_scope_exists(&self, scope: usize) -> bool {
        scope >= 1 && scope <= self.pose.scopes.len()
    }

    pub fn has_pose_root(&self) -> bool {
        self.pose.root_motion.is_some()
    }

    fn pose_resolve_path(&self, path: &[String]) -> Option<usize> {
        let mut cur = self.pose.root_motion?;
        for label in path {
            let inst = self.pose.motions.get(cur)?;
            let next = inst.sub_refs.iter().copied().find(|sid| {
                self.pose.motions.get(*sid).map(|s| s.label == *label).unwrap_or(false)
            })?;
            cur = next;
        }
        Some(cur)
    }

    pub fn pose_sub_labels(&self, path: &[String]) -> Vec<String> {
        let Some(inst_id) = self.pose_resolve_path(path) else {
            return Vec::new();
        };
        let Some(inst) = self.pose.motions.get(inst_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for sid in &inst.sub_refs {
            if let Some(s) = self.pose.motions.get(*sid) {
                if !out.contains(&s.label) {
                    out.push(s.label.clone());
                }
            }
        }
        out
    }

    pub fn pose_shape_areas(&mut self, path: &[String]) -> Vec<EmoteRect> {
        self.pose.ensure_shapes();
        let Some(inst_id) = self.pose_resolve_path(path) else {
            return Vec::new();
        };
        self.pose.motions.get(inst_id).map(|i| i.shape_areas.clone()).unwrap_or_default()
    }

    pub fn pose_contains_path(
        &mut self,
        path: &[String],
        x: f32,
        y: f32,
        label: Option<&str>,
    ) -> bool {
        self.pose.ensure_shapes();
        match self.pose_resolve_path(path) {
            Some(inst_id) => self.pose.contains_motion(inst_id, x, y, label),
            None => false,
        }
    }

    fn pose_find_descendant_inner(&self, inst_id: usize, name: &str) -> Option<Vec<String>> {
        let inst = self.pose.motions.get(inst_id)?;
        for &sid in &inst.sub_refs {
            if let Some(s) = self.pose.motions.get(sid) {
                if s.label == name {
                    return Some(vec![s.label.clone()]);
                }
            }
        }
        for &sid in &inst.sub_refs {
            if let Some(found) = self.pose_find_descendant_inner(sid, name) {
                let label = self.pose.motions.get(sid).map(|s| s.label.clone()).unwrap_or_default();
                let mut path = vec![label];
                path.extend(found);
                return Some(path);
            }
        }
        None
    }

    pub fn pose_find_descendant(&self, base: &[String], name: &str) -> Option<Vec<String>> {
        let inst_id = if base.is_empty() {
            self.pose.root_motion?
        } else {
            self.pose_resolve_path(base)?
        };
        let rel = self.pose_find_descendant_inner(inst_id, name)?;
        let mut path = base.to_vec();
        path.extend(rel);
        Some(path)
    }

    fn pose_find_shape_inner(&self, inst_id: usize, name: &str) -> Option<(Vec<String>, EmoteRect)> {
        let inst = self.pose.motions.get(inst_id)?;
        for area in &inst.shape_areas {
            if area.label == name {
                return Some((Vec::new(), area.clone()));
            }
        }
        for &sid in &inst.sub_refs {
            if let Some((rel, area)) = self.pose_find_shape_inner(sid, name) {
                let label = self.pose.motions.get(sid).map(|s| s.label.clone()).unwrap_or_default();
                let mut path = vec![label];
                path.extend(rel);
                return Some((path, area));
            }
        }
        None
    }

    pub fn pose_find_shape(&mut self, base: &[String], name: &str) -> Option<(Vec<String>, EmoteRect)> {
        self.pose.ensure_shapes();
        let inst_id = if base.is_empty() {
            self.pose.root_motion?
        } else {
            self.pose_resolve_path(base)?
        };
        let (rel, area) = self.pose_find_shape_inner(inst_id, name)?;
        let mut path = base.to_vec();
        path.extend(rel);
        Some((path, area))
    }

    pub fn timeline_loop_bounds(&self, name: &str) -> Option<(i32, i32)> {
        let (file, idx) = self.find_timeline_owned(name)?;
        let t = file.timelines.get(idx)?;
        Some((t.loop_begin, t.loop_end))
    }

    pub fn timeline_total_frames(&self, name: &str) -> f64 {
        let Some((file, idx)) = self.find_timeline_owned(name) else {
            return 0.0;
        };
        let Some(t) = file.timelines.get(idx) else {
            return 0.0;
        };
        let mut count = (emote_timeline_last_time(t) + 1).max(0) as f64;
        for variable in &t.variables {
            for frame in &variable.frames {
                if frame.time > count {
                    count = frame.time;
                }
            }
        }
        count
    }
}

impl PoseArena {
    fn contains_motion(&self, inst_id: usize, x: f32, y: f32, label: Option<&str>) -> bool {
        let Some(inst) = self.motions.get(inst_id) else {
            return false;
        };
        for area in &inst.shape_areas {
            if label.map(|l| area.label == l).unwrap_or(true) && area.contains(x, y) {
                return true;
            }
        }
        for &sub in &inst.sub_refs {
            if self.contains_motion(sub, x, y, label) {
                return true;
            }
        }
        if label.is_none() {
            for &nid in &inst.node_slots {
                if let Some(n) = self.nodes.get(nid) {
                    if n.was_drawn && emote_contains_mesh(&n.mesh_vertices, &n.mesh_indices, x, y)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Pose solving
// ---------------------------------------------------------------------------

fn node_model<'a>(arena: &'a PoseArena, motion_inst: usize, node_idx: usize) -> Option<&'a EmoteNode> {
    let inst = arena.motions.get(motion_inst)?;
    inst.file
        .motions
        .get(inst.motion_idx)?
        .nodes
        .get(node_idx)
}

fn node_label(arena: &PoseArena, nid: usize) -> String {
    let Some(n) = arena.nodes.get(nid) else {
        return String::new();
    };
    node_model(arena, n.motion_inst, n.node_idx)
        .map(|m| m.label.clone())
        .unwrap_or_default()
}

fn get_node_ref(arena: &PoseArena, inst_id: usize, node_idx: usize) -> Option<usize> {
    arena
        .motions
        .get(inst_id)?
        .node_by_index
        .get(node_idx)
        .copied()
        .flatten()
}

/// Materialize a node's full render-method chain (root + ancestors + own)
/// into `out`, applying the accumulated z translation to the root matrix.
fn materialize_chain(arena: &PoseArena, nid: usize, out: &mut Vec<EmoteRenderMethod>) {
    out.clear();
    let Some(n) = arena.nodes.get(nid) else {
        return;
    };
    if n.chain_len == 0 {
        return;
    }
    let mut cur = Some(nid);
    while let Some(id) = cur {
        let nn = &arena.nodes[id];
        if nn.has_own {
            out.push(nn.own);
        }
        cur = nn.parent_nid;
    }
    let mut root_m = arena.root_method;
    if n.z_sum != 0.0 {
        root_m.attachMat = emote_translate(&arena.root_method.attachMat, 0.0, 0.0, n.z_sum);
    }
    out.push(root_m);
    out.reverse();
}

fn ensure_motion_nodes(arena: &mut PoseArena, inst_id: usize) {
    let (file, motion_idx) = match arena.motions.get(inst_id) {
        Some(m) => (m.file.clone(), m.motion_idx),
        None => return,
    };
    let Some(motion) = file.motions.get(motion_idx) else {
        return;
    };
    if arena.motions[inst_id].nodes_built {
        return;
    }
    let ordered = motion.ordered_nodes();
    {
        let motion_len = motion.nodes.len();
        let inst = &mut arena.motions[inst_id];
        inst.node_by_index.clear();
        inst.node_by_index.resize(motion_len, None);
        inst.node_slots.clear();
        inst.node_slots.reserve(ordered.len());
        inst.sub_pool.clear();
        inst.sub_pool.resize(motion_len, None);
        inst.stencil_masks.clear();
        inst.nodes_built = true;
    }
    for &idx in ordered {
        if idx >= motion.nodes.len() {
            continue;
        }
        let nid = arena.nodes.len();
        arena.nodes.push(NodeRef::new(inst_id, idx));
        arena.motions[inst_id].node_slots.push(nid);
        arena.motions[inst_id].node_by_index[idx] = Some(nid);
    }
    let mut stencils: Vec<(usize, Vec<usize>)> = Vec::new();
    for &idx in ordered {
        if idx >= motion.nodes.len() {
            continue;
        }
        let node = &motion.nodes[idx];
        if node.r#type == 12 && !node.stencil_mask_layers.is_empty() {
            let mut masks = Vec::new();
            for name in &node.stencil_mask_layers {
                if let Some(midx) = motion.find_node(name) {
                    masks.push(midx);
                }
            }
            if !masks.is_empty() {
                stencils.push((idx, masks));
            }
        }
    }
    for (idx, masks) in stencils {
        arena.motions[inst_id].stencil_masks.insert(idx, masks);
    }
}

fn motion_progress(
    arena: &mut PoseArena,
    engine: &mut EmoteEngine,
    inst_id: usize,
    tick: f32,
    parent_nid: Option<usize>,
    lim: EmoteLimit,
) {
    let file = match arena.motions.get(inst_id) {
        Some(m) => m.file.clone(),
        None => return,
    };
    let motion_idx = match arena.motions.get(inst_id) {
        Some(m) => m.motion_idx,
        None => return,
    };
    let Some(motion) = file.motions.get(motion_idx) else {
        return;
    };
    arena.motions[inst_id].shape_areas.clear();
    arena.motions[inst_id].shape_nodes.clear();
    arena.motions[inst_id].shapes_built = true;
    arena.motions[inst_id].sub_refs.clear();
    ensure_motion_nodes(arena, inst_id);
    if arena.motions[inst_id].param_bindings.len() < motion.parameter.len() {
        arena.motions[inst_id]
            .param_bindings
            .resize(motion.parameter.len(), None);
    }
    for &ch in &motion.layer {
        let mut actual_tick = tick;
        if motion.loop_time >= 0.0 {
            if motion.loop_time == 0.0 {
                if motion.last_time > 0.0 {
                    actual_tick = (tick as f64 % motion.last_time) as f32;
                }
            } else {
                actual_tick = (tick as f64 % motion.loop_time) as f32;
            }
        }
        if let Some(nid) = get_node_ref(arena, inst_id, ch) {
            node_progress(arena, engine, nid, actual_tick, parent_nid, lim);
        }
    }
}

fn check_draw_status(
    arena: &mut PoseArena,
    engine: &mut EmoteEngine,
    nid: usize,
    node_meta: &EmoteNode,
    file: &EmoteFile,
    tick: f32,
    parent_last_type: i32,
    lim: EmoteLimit,
) {
    if parent_last_type == 0 {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    let node_type = node_meta.r#type;
    if node_meta.frames.is_empty() {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    let shape_node = node_type == 1;
    let (frame_idx, content_next) = emote_select_frame(&node_meta.frames, tick as f64, shape_node);
    arena.nodes[nid].frame_idx = frame_idx;
    arena.nodes[nid].next_frame_idx = content_next;
    let Some(fi) = frame_idx else {
        arena.nodes[nid].is_need_draw = false;
        return;
    };
    let Some(frame) = node_meta.frames.get(fi) else {
        arena.nodes[nid].is_need_draw = false;
        return;
    };
    if !frame.has_content {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    arena.nodes[nid].is_need_draw = true;
    arena.nodes[nid].is_icon = false;
    arena.nodes[nid].is_layout = false;
    arena.nodes[nid].is_shape = false;

    let resolved_icon = frame
        .resolved_icon
        .get()
        .map(|(a, b)| (a as usize, b as usize));
    let mut current_sub: Option<SubMotionRef> = None;
    if resolved_icon.is_none() && frame.kind == EmoteFrameKind::SubMotion {
        current_sub = engine.lookup_sub_motion(&frame.path);
    }
    let has_sub = current_sub.is_some();
    {
        let n = &mut arena.nodes[nid];
        n.has_current_sub = has_sub;
        n.current_sub = current_sub;
    }
    let kind = frame.kind;
    if let Some((si, ii)) = resolved_icon {
        arena.nodes[nid].is_icon = true;
        let changed = arena.nodes[nid].ic != Some((si, ii));
        if changed {
            let n = &mut arena.nodes[nid];
            n.ic = Some((si, ii));
            n.ic_texture = None;
            if let Some(ic) = file.sources.get(si).and_then(|s| s.icons.get(ii)) {
                n.width = ic.width as f32;
                n.height = ic.height as f32;
                n.origin_x = ic.origin_x as f32;
                n.origin_y = ic.origin_y as f32;
            }
        }
        arena.nodes[nid].curr_bm = frame.bm as i8;
    } else if has_sub || kind == EmoteFrameKind::Layout || kind == EmoteFrameKind::Clip {
        if kind == EmoteFrameKind::Layout && node_type == 1 {
            let n = &mut arena.nodes[nid];
            n.is_shape = true;
            n.is_need_draw = false;
            n.width = 16.0;
            n.height = 16.0;
            n.origin_x = 8.0;
            n.origin_y = 8.0;
        } else {
            let n = &mut arena.nodes[nid];
            n.is_layout = true;
            if n.width != lim.width || n.height != lim.height {
                n.width = lim.width;
                n.height = lim.height;
                n.origin_x = lim.origin_x;
                n.origin_y = lim.origin_y;
            }
        }
    } else {
        match kind {
            EmoteFrameKind::Blank => {
                let n = &mut arena.nodes[nid];
                n.width = frame.blank_w as f32;
                n.height = frame.blank_h as f32;
                n.origin_x = frame.blank_ox as f32;
                n.origin_y = frame.blank_oy as f32;
            }
            EmoteFrameKind::Shape => {
                let n = &mut arena.nodes[nid];
                n.is_shape = true;
                n.is_need_draw = false;
                n.width = 16.0;
                n.height = 16.0;
                n.origin_x = 8.0;
                n.origin_y = 8.0;
            }
            _ => {
                arena.nodes[nid].is_need_draw = false;
            }
        }
    }
}

fn frame_time_offset(f: &EmoteFrame) -> f64 {
    f.time_offset
}

fn node_progress(
    arena: &mut PoseArena,
    engine: &mut EmoteEngine,
    nid: usize,
    tick: f32,
    parent_nid: Option<usize>,
    lim: EmoteLimit,
) {
    let (mi, node_idx) = {
        let n = &arena.nodes[nid];
        (n.motion_inst, n.node_idx)
    };
    arena.nodes[nid].reset_frame(mi, node_idx);
    let (p_chain_len, p_z, p_opa, p_last_type, p_last_stencil) = match parent_nid {
        Some(pid) => {
            let p = &arena.nodes[pid];
            (
                p.chain_len,
                p.z_sum,
                p.total_opa,
                p.last_type,
                p.last_stencil,
            )
        }
        None => (
            1u16,
            0.0f32,
            arena.root_opa,
            arena.root_last_type,
            arena.root_last_stencil,
        ),
    };
    if p_chain_len == 0 {
        return;
    }
    {
        let n = &mut arena.nodes[nid];
        n.parent_nid = parent_nid;
        n.chain_len = p_chain_len;
        n.z_sum = p_z;
        n.total_opa = p_opa;
        n.last_type = p_last_type;
        n.last_stencil = p_last_stencil;
    }
    let file = arena.motions[mi].file.clone();
    let krkr = file.is_krkr();
    let motion_file = file.is_motion_file;
    let motion_idx = arena.motions[mi].motion_idx;
    let Some(motion) = file.motions.get(motion_idx) else {
        return;
    };
    let self_sync_time = motion.self_sync_time;
    let Some(node_meta) = motion.nodes.get(node_idx) else {
        return;
    };
    arena.nodes[nid].curr_tick = tick;
    let clamp_static_tick = file.is_motion_file || !krkr;
    let frames_len = node_meta.frames.len();
    let mut curr_tick = tick;
    if clamp_static_tick
        && tick as f64 > self_sync_time
        && frames_len > 1
        && node_meta.frames[frames_len - 2].r#type == FRAME_TYPE_HOLD
        && node_meta.frames[frames_len - 1].r#type == FRAME_TYPE_EMPTY
    {
        curr_tick = self_sync_time as f32;
    }
    if clamp_static_tick
        && frames_len == 2
        && node_meta.frames[0].r#type == FRAME_TYPE_HOLD
        && node_meta.frames[1].r#type == FRAME_TYPE_EMPTY
    {
        curr_tick = node_meta.frames[0].time as f32;
    }
    if clamp_static_tick
        && frames_len > 1
        && node_meta.frames[frames_len - 1].r#type == FRAME_TYPE_EMPTY
        && node_meta.frames[frames_len - 2].r#type == FRAME_TYPE_LINEAR
    {
        curr_tick = curr_tick.min(node_meta.frames[frames_len - 2].time as f32);
    }
    if node_meta.r#type == 12 {
        check_draw_status(arena, engine, nid, node_meta, &file, curr_tick, p_last_type, lim);
        let n = &mut arena.nodes[nid];
        n.is_need_draw = true;
        n.is_layout = true;
        n.origin_x = lim.origin_x;
        n.origin_y = lim.origin_y;
        n.width = lim.width;
        n.height = lim.height;
    } else if node_meta.is_parameterized {
        let new_tick = motion_get_tick_by_idx(arena, engine, mi, node_meta.parameter_index);
        if new_tick >= 0.0 {
            check_draw_status(arena, engine, nid, node_meta, &file, new_tick, p_last_type, lim);
            arena.nodes[nid].curr_tick = new_tick;
            curr_tick = new_tick;
        } else {
            arena.nodes[nid].is_need_draw = false;
        }
    } else {
        check_draw_status(arena, engine, nid, node_meta, &file, curr_tick, p_last_type, lim);
    }

    // stencil scope resolution
    let inherited = p_last_stencil;
    let mut active_stencil = inherited;
    if node_meta.r#type == 12 && !node_meta.stencil_mask_layers.is_empty() {
        let mut mask_layers = Vec::new();
        if let Some(indices) = arena.motions[mi].stencil_masks.get(&node_idx) {
            for &midx in indices {
                if let Some(mask_nid) = get_node_ref(arena, mi, midx) {
                    mask_layers.push(mask_nid);
                }
            }
        }
        if !mask_layers.is_empty() {
            let sid = arena.alloc_scope(StencilScope {
                parent: inherited,
                mask_layers,
            });
            active_stencil = Some(sid);
        }
    }

    {
        let n = &arena.nodes[nid];
        let is_need_draw = n.is_need_draw;
        let width = n.width;
        let height = n.height;
        if (!is_need_draw && (width == 0.0 || height == 0.0)) || node_meta.r#type == 7 {
            let n = &mut arena.nodes[nid];
            n.origin_x = lim.origin_x;
            n.origin_y = lim.origin_y;
            n.width = lim.width;
            n.height = lim.height;
        } else {
            let fi = arena.nodes[nid].frame_idx;
            let nfi = arena.nodes[nid].next_frame_idx;
            let frame = fi.and_then(|i| node_meta.frames.get(i));
            let next_frame = nfi.and_then(|i| node_meta.frames.get(i));
            let frame = match frame {
                Some(f) => f,
                None => return,
            };
            let curr_coordx;
            let curr_coordy;
            let curr_coordz;
            let curr_opa;
            let curr_angle;
            let curr_sx;
            let curr_sy;
            let curr_zx;
            let curr_zy;
            let curr_ox;
            let curr_oy;
            let curr_time_offset;
            let mut is_need_bp = false;
            let mut curr_bp = [0.0f32; 32];
            let mut f_coordx = frame.coord_x;
            let mut f_coordy = frame.coord_y;
            if f_coordx.is_nan() {
                f_coordx = -lim.origin_x as f64;
            }
            if f_coordy.is_nan() {
                f_coordy = -lim.origin_y as f64;
            }
            if f_coordx.is_infinite() {
                f_coordx = (lim.width - lim.origin_x) as f64;
            }
            if f_coordy.is_infinite() {
                f_coordy = (lim.height - lim.origin_y) as f64;
            }
            if let Some(nf) = next_frame.filter(|_| emote_frame_interpolates(frame.r#type)) {
                let mut n_coordx = nf.coord_x;
                let mut n_coordy = nf.coord_y;
                if n_coordx.is_nan() {
                    n_coordx = -lim.origin_x as f64;
                }
                if n_coordy.is_nan() {
                    n_coordy = -lim.origin_y as f64;
                }
                if n_coordx.is_infinite() {
                    n_coordx = (lim.width - lim.origin_x) as f64;
                }
                if n_coordy.is_infinite() {
                    n_coordy = (lim.height - lim.origin_y) as f64;
                }
                let dt = nf.time - frame.time;
                let k = if dt != 0.0 { (curr_tick as f64 - frame.time) / dt } else { 0.0 };
                curr_coordx = f_coordx + (n_coordx - f_coordx) * k;
                curr_coordy = f_coordy + (n_coordy - f_coordy) * k;
                curr_coordz = frame.coord_z + (nf.coord_z - frame.coord_z) * k;
                let opa0 = frame_opa(&frame, motion_file);
                let opa1 = frame_opa(nf, motion_file);
                curr_opa = (opa0 + (opa1 - opa0) * k) as f32;
                if nf.angle < 180.0 && frame.angle > 180.0 {
                    curr_angle = (frame.angle - 360.0
                        + (nf.angle + 360.0 - frame.angle) * k) as f32;
                } else if nf.angle > 180.0 && frame.angle < 180.0 {
                    curr_angle = (frame.angle + (nf.angle - 360.0 - frame.angle) * k) as f32;
                } else {
                    curr_angle = (frame.angle + (nf.angle - frame.angle) * k) as f32;
                }
                curr_sx = (frame.sx + (nf.sx - frame.sx) * k) as f32;
                curr_sy = (frame.sy + (nf.sy - frame.sy) * k) as f32;
                curr_zx = (frame.zx + (nf.zx - frame.zx) * k) as f32;
                curr_zy = (frame.zy + (nf.zy - frame.zy) * k) as f32;
                curr_ox = (frame.ox + (nf.ox - frame.ox) * k) as f32;
                curr_oy = (frame.oy + (nf.oy - frame.oy) * k) as f32;
                let to0 = frame_time_offset(&frame);
                let to1 = frame_time_offset(nf);
                curr_time_offset = (to0 + (to1 - to0) * k) as f32;
                if frame.has_bp || nf.has_bp {
                    is_need_bp = true;
                    for i in 0..32 {
                        curr_bp[i] = (frame.bp[i] as f64
                            + (nf.bp[i] as f64 - frame.bp[i] as f64) * k)
                            as f32;
                    }
                }
            } else {
                curr_coordx = f_coordx;
                curr_coordy = f_coordy;
                curr_coordz = frame.coord_z;
                curr_opa = frame_opa(&frame, motion_file) as f32;
                curr_angle = frame.angle as f32;
                curr_sx = frame.sx as f32;
                curr_sy = frame.sy as f32;
                curr_zx = frame.zx as f32;
                curr_zy = frame.zy as f32;
                curr_ox = frame.ox as f32;
                curr_oy = frame.oy as f32;
                curr_time_offset = frame_time_offset(&frame) as f32;
                if frame.has_bp {
                    is_need_bp = true;
                    curr_bp = frame.bp;
                }
            }
            {
                let n = &mut arena.nodes[nid];
                n.curr_coordx = curr_coordx as f32;
                n.curr_coordy = curr_coordy as f32;
                n.curr_coordz = curr_coordz as f32;
                n.curr_opa = curr_opa;
                n.curr_angle = curr_angle;
                n.curr_sx = curr_sx;
                n.curr_sy = curr_sy;
                n.curr_zx = curr_zx;
                n.curr_zy = curr_zy;
                n.curr_ox = curr_ox;
                n.curr_oy = curr_oy;
                n.curr_time_offset = curr_time_offset;
                n.is_need_bp = is_need_bp;
                if is_need_bp {
                    n.curr_bp = curr_bp;
                }
            }
            let is_shape = arena.nodes[nid].is_shape;
            if is_shape && frame.shape_type == 0 {
                arena.nodes[nid].width = 2.0;
                arena.nodes[nid].height = 2.0;
            }
            if is_shape {
                let w = arena.nodes[nid].width;
                let h = arena.nodes[nid].height;
                arena.nodes[nid].origin_x = w * 0.5;
                arena.nodes[nid].origin_y = h * 0.5;
            }
            let is_layout = arena.nodes[nid].is_layout;
            let mut emt = EmoteRenderMethod::default();
            emt.r#type = if is_layout { 3 } else { 2 };
            if is_need_bp {
                emt.controlPts = curr_bp;
                emt.r#type = 1;
                if !krkr {
                    emt.warpMode = if node_meta.mesh_sync_child_mask == 1 { 2 } else { 1 };
                }
            }
            emt.opa = curr_opa;
            emt.currCoordx = curr_coordx as f32;
            emt.currCoordy = curr_coordy as f32;
            emt.currAngle = curr_angle;
            emt.currSx = curr_sx;
            emt.currSy = curr_sy;
            emt.currZx = curr_zx;
            emt.currZy = curr_zy;
            emt.currOx = curr_ox;
            emt.currOy = curr_oy;
            emt.currInheritMask = node_meta.inherit_mask;
            emt.transformOrder = node_meta.transform_order;
            emt.originX = arena.nodes[nid].origin_x;
            emt.originY = arena.nodes[nid].origin_y;
            emt.width = arena.nodes[nid].width;
            emt.height = arena.nodes[nid].height;
            emt.stencil = active_stencil;
            let z_delta = curr_coordz as f32;
            let n = &mut arena.nodes[nid];
            n.has_own = true;
            n.own = emt;
            n.z_sum = p_z + z_delta;
            n.total_opa = p_opa * emt.opa;
            n.last_type = emt.r#type;
            n.last_stencil = active_stencil;
            n.chain_len = p_chain_len + 1;
        }
    }

    let fi = arena.nodes[nid].frame_idx;
    let frame_opt = fi.and_then(|i| node_meta.frames.get(i));
    if engine.sampling_physics && frame_opt.is_some() && !node_meta.removed {
        if arena.nodes[nid].chain_len > 0 && engine.physics.needsAnchor(&node_meta.label) {
            let mut chain_buf = std::mem::take(&mut arena.chain_buf);
            materialize_chain(arena, nid, &mut chain_buf);
            if !chain_buf.is_empty() {
                let (x, y) = emote_evaluate_surface_chain(&chain_buf, 0.5, 0.5);
                engine
                    .physics
                    .setAnchor(&node_meta.label, Vector3::new(x as f64, -(y as f64), 0.0));
            }
            arena.chain_buf = chain_buf;
        }
    }
    let is_shape = arena.nodes[nid].is_shape;
    if !engine.sampling_physics
        && is_shape
        && frame_opt.is_some()
        && !node_meta.removed
        && arena.nodes[nid].chain_len > 0
    {
        // Shape hit-test meshes are built lazily on the first hit query after
        // this pose update, so progress does not pay for them every frame.
        let m = &mut arena.motions[mi];
        m.shape_nodes.push(nid);
        m.shapes_built = false;
    }

    let is_icon = arena.nodes[nid].is_icon;
    let is_need_draw = arena.nodes[nid].is_need_draw;
    if !engine.sampling_physics
        && is_icon
        && is_need_draw
        && arena.nodes[nid].chain_len > 0
    {
        let mut div = node_meta.mesh_division;
        if div < 2 {
            if engine.adaptive_mesh_fallback {
                let (iw, ih) = {
                    let n = &arena.nodes[nid];
                    if let Some((si, ii)) = n.ic {
                        match (
                            arena.motions[mi].file.sources.get(si),
                            arena.motions[mi]
                                .file
                                .sources
                                .get(si)
                                .and_then(|s| s.icons.get(ii)),
                        ) {
                            (Some(_), Some(ic)) => (ic.width, ic.height),
                            _ => (n.width as f64, n.height as f64),
                        }
                    } else {
                        (n.width as f64, n.height as f64)
                    }
                };
                div = adaptive_mesh_division(iw, ih);
            } else {
                div = 8;
            }
        }
        div = div.min(254);
        let mut chain_buf = std::mem::take(&mut arena.chain_buf);
        let mut geom_buf = std::mem::take(&mut arena.geom_buf);
        materialize_chain(arena, nid, &mut chain_buf);
        geom_buf.clear();
        let last_method = chain_buf.len() - 1;
        for (idx, m) in chain_buf.iter().enumerate() {
            let affine = m.currCoordx != 0.0
                || m.currCoordy != 0.0
                || m.currAngle != 0.0
                || m.currZx != 1.0
                || m.currZy != 1.0
                || m.currSx != 0.0
                || m.currSy != 0.0;
            let filters_mask = (m.currInheritMask & K_EMOTE_LINEAR_INHERIT_MASK)
                != K_EMOTE_LINEAR_INHERIT_MASK;
            if idx == 0 || idx == last_method || m.r#type == 1 || affine || filters_mask {
                geom_buf.push(*m);
            }
        }
        let contains_mesh = geom_buf.iter().any(|m| m.r#type == 1);
        let n = &mut arena.nodes[nid];
        if contains_mesh {
            emote_build_subdiv_mesh(
                &geom_buf,
                div,
                div,
                &mut n.mesh_vertices,
                &mut n.mesh_indices,
            );
        } else {
            emote_build_rect_mesh(&geom_buf, &mut n.mesh_vertices, &mut n.mesh_indices);
        }
        arena.chain_buf = chain_buf;
        arena.geom_buf = geom_buf;
    } else {
        arena.nodes[nid].mesh_vertices.clear();
        arena.nodes[nid].mesh_indices.clear();
    }
    // children + sub-motion recursion
    let child_tick = if krkr { tick } else { curr_tick };
    let child_lim = EmoteLimit {
        origin_x: arena.nodes[nid].origin_x,
        origin_y: arena.nodes[nid].origin_y,
        width: arena.nodes[nid].width,
        height: arena.nodes[nid].height,
        z_max: lim.z_max,
        view_w: lim.view_w,
        view_h: lim.view_h,
    };
    for &ch in &node_meta.children {
        if let Some(child_id) = get_node_ref(arena, mi, ch) {
            node_progress(arena, engine, child_id, child_tick, Some(nid), child_lim);
        }
    }
    if arena.nodes[nid].has_current_sub {
        if let Some(sub) = arena.nodes[nid].current_sub.clone() {
        let node_idx_ = arena.nodes[nid].node_idx;
        if arena.motions[mi].sub_pool.len() <= node_idx_ {
            arena.motions[mi].sub_pool.resize(node_idx_ + 1, None);
        }
        let reuse = match arena.motions[mi].sub_pool[node_idx_] {
            Some(sid) => {
                let s = &arena.motions[sid];
                s.motion_idx == sub.motion_idx && Rc::ptr_eq(&s.file, &sub.file)
            }
            None => false,
        };
        let sub_id = if reuse {
            arena.motions[mi].sub_pool[node_idx_].unwrap()
        } else {
            let label = node_meta.label.clone();
            let sid = arena.motions.len();
            arena
                .motions
                .push(MotionInst::new(sub.file.clone(), sub.motion_idx, Some(nid), label));
            arena.motions[mi].sub_pool[node_idx_] = Some(sid);
            sid
        };
        // NOTE: the C++ runtime sizes the *sub motion's* param binding list;
        // ensure it lazily inside get_tick_by_idx as well.
        arena.nodes[nid].current_sub_inst = Some(sub_id);
        let mut sub_tick: f64 = (if krkr { tick } else { curr_tick }) as f64
            + arena.nodes[nid].curr_time_offset as f64;
        if engine.motion_file_timing {
            if let Some(frame) = frame_opt.as_ref() {
                let key = mix_clock_key(
                    mix_clock_key(
                        mix_clock_key(
                            arena.motions[mi].instance_key,
                            node_idx_ as u64,
                        ),
                        fi.unwrap_or(0) as u64,
                    ),
                    (sub.file.uid() << 32) ^ sub.motion_idx as u64,
                );
                let local_tick = if let Some(v) = engine.sub_clocks_next.get(&key) {
                    *v
                } else {
                    let prev = engine.sub_clocks.get(&key).copied();
                    let lt = match prev {
                        Some(p) => p + engine.sub_motion_delta,
                        None => frame.time_offset,
                    };
                    engine.sub_clocks_next.insert(key, lt);
                    lt
                };
                arena.motions[sub_id].instance_key = key;
                sub_tick = local_tick;
            }
        }
        let parent_inst = mi;
        if !arena.motions[parent_inst].sub_refs.contains(&sub_id) {
            arena.motions[parent_inst].sub_refs.push(sub_id);
        }
        let sub_lim = EmoteLimit {
            origin_x: arena.nodes[nid].origin_x,
            origin_y: arena.nodes[nid].origin_y,
            width: arena.nodes[nid].width,
            height: arena.nodes[nid].height,
            z_max: lim.z_max,
            view_w: lim.view_w,
            view_h: lim.view_h,
        };
        motion_progress(arena, engine, sub_id, sub_tick as f32, Some(nid), sub_lim);
        }
    }
}

fn motion_get_tick_by_idx(
    arena: &mut PoseArena,
    engine: &mut EmoteEngine,
    inst_id: usize,
    idx: i32,
) -> f32 {
    if idx < 0 {
        return -1.0;
    }
    let idx = idx as usize;
    let (file, motion_idx) = match arena.motions.get(inst_id) {
        Some(m) => (m.file.clone(), m.motion_idx),
        None => return -1.0,
    };
    let motion = match file.motions.get(motion_idx) {
        Some(m) => m,
        None => return -1.0,
    };
    if idx >= motion.parameter.len() {
        return -1.0;
    }
    let param = &motion.parameter[idx];
    let mut curr_val: f32 = 0.0;
    let control_or_file = engine.control_variable(&param.id).map(|v| {
        curr_val = v;
    }).is_some()
        || file.get_variable_value(&param.id, &mut curr_val);
    if !control_or_file {
        if file.is_motion_file {
            if let Some(cache) = engine.find_motion_parameters(file.uid(), motion_idx) {
                if let Some(&v) = cache.get(&param.id) {
                    if motion.last_time < 0.0 {
                        return v;
                    }
                    let denom = param.range_end + 1.0 - param.range_begin;
                    return (v as f64 * motion.last_time / denom) as f32;
                }
            }
            if arena.motions[inst_id].parent_node.is_some() {
                if arena.motions[inst_id].param_bindings.len() <= idx {
                    arena.motions[inst_id]
                        .param_bindings
                        .resize(idx + 1, None);
                }
                let has_binding = arena.motions[inst_id].param_bindings[idx].is_some();
                if !has_binding {
                    let keys = param_binding_candidates(arena, inst_id, &param.id);
                    arena.motions[inst_id].param_bindings[idx] = Some(EmoteParamBinding {
                        candidates: keys,
                        value: 0.0,
                        present: false,
                    });
                }
                if let Some(binding) = arena.motions[inst_id].param_bindings[idx].as_mut() {
                    binding.present = false;
                    for key in &binding.candidates {
                        if let Some(slot) = engine.var_cache.get(key) {
                            if slot.present {
                                binding.value = slot.value;
                                binding.present = true;
                                break;
                            }
                        }
                    }
                    if binding.present {
                        if motion.last_time < 0.0 {
                            return binding.value as f32;
                        }
                        let denom = param.range_end + 1.0 - param.range_begin;
                        return (binding.value * motion.last_time / denom) as f32;
                    }
                }
            }
        }
    }
    param.trans_to_tick(curr_val as f64) as f32
}

fn param_binding_candidates(arena: &PoseArena, inst_id: usize, param_id: &str) -> Vec<String> {
    let mut inner_to_outer = Vec::new();
    let mut node_opt = arena.motions.get(inst_id).and_then(|m| m.parent_node);
    let mut guard = 0;
    while let Some(nid) = node_opt {
        guard += 1;
        if guard > 256 {
            break;
        }
        let Some(n) = arena.nodes.get(nid) else { break };
        let label = node_label(arena, nid);
        if !label.is_empty() {
            inner_to_outer.push(control_key(&label));
        }
        node_opt = arena.motions.get(n.ref_mtn_inst(arena)).and_then(|m| m.parent_node);
    }
    if inner_to_outer.is_empty() {
        return Vec::new();
    }
    let outer_to_inner: Vec<String> = inner_to_outer.into_iter().rev().collect();
    let mut keys: Vec<String> = Vec::new();
    let mut add = |key: String| {
        if !keys.contains(&key) {
            keys.push(key);
        }
    };
    for start in 0..outer_to_inner.len() {
        let mut full = String::new();
        for k in start..outer_to_inner.len() {
            if !full.is_empty() {
                full.push('/');
            }
            full.push_str(&outer_to_inner[k]);
        }
        full.push('/');
        full.push_str(param_id);
        add(full);
    }
    for label in &outer_to_inner {
        add(format!("{}/{}", label, param_id));
    }
    keys
}

impl NodeRef {
    fn ref_mtn_inst(&self, _arena: &PoseArena) -> usize {
        self.motion_inst
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

fn get_current_render_z(arena: &PoseArena, nid: usize) -> f32 {
    let Some(n) = arena.nodes.get(nid) else {
        return 0.0;
    };
    if n.chain_len == 0 {
        return 0.0;
    }
    let m = &arena.root_method.attachMat;
    if n.z_sum != 0.0 {
        m.m[2] * 0.0 + m.m[6] * 0.0 + m.m[10] * n.z_sum + m.m[14]
    } else {
        m.m[3 * 4 + 2]
    }
}

fn motion_draw(
    arena: &mut PoseArena,
    host: &mut dyn EmoteRenderHost,
    inst_id: usize,
    target: usize,
    lim: EmoteLimit,
    mask_pool: &mut EmoteMaskPool,
) {
    match arena.motions.get(inst_id) {
        Some(inst) if !inst.node_slots.is_empty() => {}
        _ => return,
    }
    let mut draw_list = std::mem::take(&mut arena.draw_list);
    let mut stack = std::mem::take(&mut arena.draw_stack);
    draw_list.clear();
    stack.clear();
    stack.extend_from_slice(&arena.motions[inst_id].node_slots);
    while let Some(nid) = stack.pop() {
        let Some(n) = arena.nodes.get(nid) else { continue };
        if !n.has_current_sub {
            draw_list.push(nid);
        } else if let Some(sub_id) = n.current_sub_inst {
            if let Some(sub) = arena.motions.get(sub_id) {
                stack.extend_from_slice(&sub.node_slots);
            }
        }
    }
    draw_list.sort_by(|&a, &b| {
        get_current_render_z(arena, a)
            .partial_cmp(&get_current_render_z(arena, b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for &nid in draw_list.iter() {
        let drawn = node_draw(arena, host, target, lim, Some(mask_pool), nid, false);
        if let Some(n) = arena.nodes.get_mut(nid) {
            n.was_drawn = drawn;
        }
    }
    arena.draw_list = draw_list;
    arena.draw_stack = stack;
    let _ = inst_id;
}

fn node_draw(
    arena: &PoseArena,
    host: &mut dyn EmoteRenderHost,
    target: usize,
    lim: EmoteLimit,
    mask_pool: Option<&mut EmoteMaskPool>,
    nid: usize,
    as_mask: bool,
) -> bool {
    let Some(n) = arena.nodes.get(nid) else {
        return false;
    };
    if !n.is_need_draw || !n.is_icon || n.chain_len == 0 {
        return false;
    }
    let node_meta = match node_model(arena, n.motion_inst, n.node_idx) {
        Some(m) => m,
        None => return false,
    };
    if node_meta.removed {
        return false;
    }
    let Some((si, ii)) = n.ic else {
        return false;
    };
    if n.mesh_vertices.is_empty() || n.mesh_indices.is_empty() {
        return false;
    }
    let file = &arena.motions[n.motion_inst].file;
    let texture = match n.ic_texture {
        Some(t) => t,
        None => match host.icon_texture(file, si, ii) {
            Some(t) => t,
            None => return false,
        },
    };
    if as_mask {
        host.set_target(target);
    } else {
        let scope = n.last_stencil;
        let mask = match (scope, mask_pool) {
            (Some(scope), Some(pool)) => resolve_mask(arena, pool, host, scope, lim, 0),
            _ => None,
        };
        host.set_target(target);
        host.set_mask(mask);
    }
    let total_opa = if as_mask { 1.0 } else { n.total_opa };
    let blend_mode = n.curr_bm as i32;
    let mut uniform_color = [0.0f32; 4];
    let mut color_modulation = [1.0f32; 4];
    let frame_opt = n.frame_idx.and_then(|i| node_meta.frames.get(i));
    if let Some(frame) = frame_opt {
        let mut r = 1.0f32;
        let mut g = 1.0f32;
        let mut b = 1.0f32;
        let mut a = 1.0f32;
        if frame.has_color {
            let c = frame.color as u32;
            if file.is_krkr() {
                a = ((c >> 24) & 0xFF) as f32 / 255.0;
                r = ((c >> 16) & 0xFF) as f32 / 255.0;
                g = ((c >> 8) & 0xFF) as f32 / 255.0;
                b = (c & 0xFF) as f32 / 255.0;
            } else {
                r = ((c >> 24) & 0xFF) as f32 / 255.0;
                g = ((c >> 16) & 0xFF) as f32 / 255.0;
                b = ((c >> 8) & 0xFF) as f32 / 255.0;
                a = (c & 0xFF) as f32 / 255.0;
            }
        }
        if blend_mode == 21 {
            uniform_color = [r, g, b, a];
        } else if frame.has_color {
            color_modulation[0] = (r * (255.0 / 128.0)).min(2.0);
            color_modulation[1] = (g * (255.0 / 128.0)).min(2.0);
            color_modulation[2] = (b * (255.0 / 128.0)).min(2.0);
            color_modulation[3] = a;
        }
    }
    host.set_blend(
        blend_mode,
        total_opa,
        if blend_mode == 21 {
            Some(uniform_color)
        } else {
            None
        },
        color_modulation,
    );
    if blend_mode == 6 || total_opa <= 0.0 {
        return false;
    }
    host.draw_mesh(
        &n.mesh_vertices,
        &n.mesh_indices,
        texture,
        total_opa,
        color_modulation,
    );
    true
}

fn resolve_mask(
    arena: &PoseArena,
    pool: &mut EmoteMaskPool,
    host: &mut dyn EmoteRenderHost,
    scope_id: usize,
    lim: EmoteLimit,
    depth: i32,
) -> Option<usize> {
    if depth > 8 || scope_id == 0 {
        return None;
    }
    let scope = arena.scopes.get(scope_id - 1)?;
    for slot in &pool.slots {
        if slot.target != 0 && slot.key == Some(scope_id) {
            return Some(slot.target);
        }
    }
    if pool.empty.contains(&scope_id) {
        return match scope.parent {
            Some(p) => resolve_mask(arena, pool, host, p, lim, depth + 1),
            None => None,
        };
    }
    pool.ensure_slots(MASK_SLOT_COUNT);
    let parent_mask = match scope.parent {
        Some(p) => resolve_mask(arena, pool, host, p, lim, depth + 1),
        None => None,
    };
    let is_ancestor_scope = |key: usize| -> bool {
        let mut s = scope.parent;
        while let Some(id) = s {
            if id == key {
                return true;
            }
            s = if id >= 1 {
                arena.scopes.get(id - 1).and_then(|sc| sc.parent)
            } else {
                None
            };
        }
        false
    };
    let slot_count = pool.slots.len();
    let mut chosen: Option<usize> = None;
    for pass in 0..slot_count {
        let idx = (pool.cursor + pass) % slot_count;
        let key = pool.slots[idx].key;
        let ok = match key {
            None => true,
            Some(k) if k == scope_id => true,
            Some(k) => !is_ancestor_scope(k),
        };
        if ok && pool.slots[idx].target != 0 {
            chosen = Some(idx);
            pool.cursor = (pool.cursor + pass + 1) % slot_count;
            break;
        }
    }
    let Some(chosen_idx) = chosen else {
        return parent_mask;
    };
    let chosen_target = pool.slots[chosen_idx].target;
    host.clear_target(chosen_target);
    host.set_mask(parent_mask);
    let mut drawn = false;
    if let Some(scope) = arena.scopes.get(scope_id - 1) {
        for &layer_nid in &scope.mask_layers {
            if node_draw(arena, host, chosen_target, lim, None, layer_nid, true) {
                drawn = true;
            }
        }
    }
    host.set_mask(None);
    if !drawn {
        pool.slots[chosen_idx].key = None;
        pool.empty.push(scope_id);
        return parent_mask;
    }
    pool.slots[chosen_idx].key = Some(scope_id);
    Some(chosen_target)
}

/// Compute the draw-time icon texture handle for a node (helper for hosts that
/// do not cache inside `node_draw`). Kept for API completeness.
pub fn icon_texture_key(file_uid: u64, src: usize, icon: usize) -> u64 {
    file_uid ^ ((src as u64) << 32) ^ (icon as u64)
}
