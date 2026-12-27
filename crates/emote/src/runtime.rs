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
    render_method: Vec<EmoteRenderMethod>,
    node_slots: Vec<usize>,
    node_by_index: Vec<Option<usize>>,
    sub_pool: Vec<Option<usize>>,
    sub_refs: Vec<usize>,
    shape_areas: Vec<EmoteRect>,
    param_bindings: Vec<Option<EmoteParamBinding>>,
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
            render_method: Vec::new(),
            node_slots: Vec::new(),
            node_by_index: Vec::new(),
            sub_pool: Vec::new(),
            sub_refs: Vec::new(),
            shape_areas: Vec::new(),
            param_bindings: Vec::new(),
        }
    }
}

struct NodeRef {
    motion_inst: usize,
    node_idx: usize,
    parent_node: Option<usize>,
    current_sub: Option<SubMotionRef>,
    current_sub_inst: Option<usize>,
    render_method: Vec<EmoteRenderMethod>,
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
    fn new(motion_inst: usize, node_idx: usize, parent_node: Option<usize>) -> Self {
        NodeRef {
            motion_inst,
            node_idx,
            parent_node,
            current_sub: None,
            current_sub_inst: None,
            render_method: Vec::new(),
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
}

#[derive(Default)]
struct PoseArena {
    motions: Vec<MotionInst>,
    nodes: Vec<NodeRef>,
    scopes: HashMap<usize, StencilScope>,
    next_scope: usize,
    root_motion: Option<usize>,
}

impl PoseArena {
    fn clear(&mut self) {
        self.motions.clear();
        self.nodes.clear();
        self.scopes.clear();
        self.next_scope = 0;
        self.root_motion = None;
    }
    fn alloc_scope(&mut self, scope: StencilScope) -> usize {
        self.next_scope += 1;
        let id = self.next_scope;
        self.scopes.insert(id, scope);
        id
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
        }
    }

    fn rand_next(&mut self) -> u32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        (x >> 16) as u32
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

    fn find_var_by_name(&self, name: &str) -> Option<EmoteVar> {
        let key = control_key(name);
        for f in self.files() {
            if let Some(v) = f.find_var(&key) {
                return Some(v.clone());
            }
        }
        None
    }

    fn control_variable(&self, name: &str) -> Option<f32> {
        self.control_variables.get(&control_key(name)).copied()
    }

    fn named_variable_slot(&mut self, key: &str) -> &mut EmoteNamedVariable {
        self.var_cache
            .entry(key.to_string())
            .or_insert(EmoteNamedVariable::default())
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
        let key = control_key(name);
        self.var_cache
            .get(&key)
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
                let v = current + (eye.end_frame - current) * ratio;
                self.control_variables.insert(key, v);
            }
        }
        self.rng_state = rng;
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
        let mut remove_tweens = Vec::new();
        for (k, tw) in self.variable_tweens.iter() {
            self.base_variables.insert(k.clone(), tw.value(td) as f32);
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
                    *out = next as f32;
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
                        *base = (cur + (value - cur) * p.blend.value(td)) as f32;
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
        pose.clear();
        let mut root = MotionInst::new(main_file.clone(), main_motion_idx, None, String::new());
        let mk = main_key.unwrap_or((0, 0));
        root.instance_key = mix_clock_key(0, ((mk.0 << 32) ^ mk.1 as u64) as u64);
        pose.motions.push(root);
        pose.root_motion = Some(0);
        motion_progress(&mut pose, self, 0, tick, render_list, lim);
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

    pub fn physics_sample(&mut self, tick: f32, root: &EmoteRenderMethod, lim: EmoteLimit) {
        if self.physics.empty() {
            return;
        }
        let Some((main_file, main_motion_idx)) = self.main_motion.clone() else {
            return;
        };
        self.physics.beginAnchors();
        self.sampling_physics = true;
        let mut tmp = PoseArena::default();
        tmp.motions.push(MotionInst::new(main_file, main_motion_idx, None, String::new()));
        tmp.root_motion = Some(0);
        let chain = [root.clone()];
        motion_progress(&mut tmp, self, 0, tick, &chain, lim);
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
            self.control_variables.insert(control_key(&name), value as f32);
        }
    }

    pub fn hit_contains(
        &self,
        root: usize,
        x: f32,
        y: f32,
        label: Option<&str>,
    ) -> bool {
        self.pose.contains_motion(root, x, y, label)
    }

    pub fn pose_scope_exists(&self, scope: usize) -> bool {
        self.pose.scopes.contains_key(&scope)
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

    pub fn pose_shape_areas(&self, path: &[String]) -> Vec<EmoteRect> {
        let Some(inst_id) = self.pose_resolve_path(path) else {
            return Vec::new();
        };
        self.pose.motions.get(inst_id).map(|i| i.shape_areas.clone()).unwrap_or_default()
    }

    pub fn pose_contains_path(
        &self,
        path: &[String],
        x: f32,
        y: f32,
        label: Option<&str>,
    ) -> bool {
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

    pub fn pose_find_shape(&self, base: &[String], name: &str) -> Option<(Vec<String>, EmoteRect)> {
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

fn model_node_frames_len(arena: &PoseArena, mi: usize, node_idx: usize) -> usize {
    node_model(arena, mi, node_idx)
        .map(|n| n.frames.len())
        .unwrap_or(0)
}

fn model_motion_self_sync(arena: &PoseArena, mi: usize) -> f64 {
    arena
        .motions
        .get(mi)
        .and_then(|inst| inst.file.motions.get(inst.motion_idx))
        .map(|m| m.self_sync_time)
        .unwrap_or(0.0)
}

fn node_frame_clone(arena: &PoseArena, mi: usize, node_idx: usize, fidx: usize) -> Option<EmoteFrame> {
    node_model(arena, mi, node_idx)
        .and_then(|n| n.frames.get(fidx))
        .cloned()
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

fn motion_progress(
    arena: &mut PoseArena,
    engine: &mut EmoteEngine,
    inst_id: usize,
    tick: f32,
    incoming: &[EmoteRenderMethod],
    lim: EmoteLimit,
) {
    let (file, motion_idx) = match arena.motions.get(inst_id) {
        Some(m) => (m.file.clone(), m.motion_idx),
        None => return,
    };
    let motion = match file.motions.get(motion_idx) {
        Some(m) => m.clone(),
        None => return,
    };
    arena.motions[inst_id].shape_areas.clear();
    arena.motions[inst_id].render_method = incoming.to_vec();
    let ordered = motion.ordered_nodes().to_vec();
    let total_slots = ordered.len().max(motion.nodes.len());
    arena.motions[inst_id].node_by_index = vec![None; motion.nodes.len()];
    arena.motions[inst_id].node_slots.clear();
    arena.motions[inst_id].node_slots.reserve(ordered.len());
    for &idx in &ordered {
        if idx >= motion.nodes.len() {
            continue;
        }
        let parent_node = arena.motions[inst_id].parent_node;
        let nid = arena.nodes.len();
        arena
            .nodes
            .push(NodeRef::new(inst_id, idx, parent_node));
        arena.motions[inst_id].node_slots.push(nid);
        arena.motions[inst_id].node_by_index[idx] = Some(nid);
    }
    let _ = total_slots;
    arena.motions[inst_id].sub_pool = vec![None; motion.nodes.len()];
    arena.motions[inst_id].sub_refs.clear();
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
            node_progress(arena, engine, nid, actual_tick, incoming, lim);
        }
    }
}

fn check_draw_status(
    arena: &mut PoseArena,
    engine: &EmoteEngine,
    nid: usize,
    tick: f32,
    render_list: &[EmoteRenderMethod],
    lim: EmoteLimit,
    krkr: bool,
) {
    if render_list.last().map(|m| m.r#type == 0).unwrap_or(false) {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    let (inst_id, node_idx) = {
        let n = &arena.nodes[nid];
        (n.motion_inst, n.node_idx)
    };
    let (node_type, frames_len) = match node_model(arena, inst_id, node_idx) {
        Some(n) => (n.r#type, n.frames.len()),
        None => {
            arena.nodes[nid].is_need_draw = false;
            return;
        }
    };
    if frames_len == 0 {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    let shape_node = node_type == 1;
    let (frame_idx, content_next) = {
        let frames = &node_model(arena, inst_id, node_idx).unwrap().frames;
        emote_select_frame(frames, tick as f64, shape_node)
    };
    arena.nodes[nid].frame_idx = frame_idx;
    arena.nodes[nid].next_frame_idx = content_next;
    let Some(fi) = frame_idx else {
        arena.nodes[nid].is_need_draw = false;
        return;
    };
    let frame = match node_model(arena, inst_id, node_idx).and_then(|n| n.frames.get(fi)) {
        Some(f) => f.clone(),
        None => {
            arena.nodes[nid].is_need_draw = false;
            return;
        }
    };
    if !frame.has_content {
        arena.nodes[nid].is_need_draw = false;
        return;
    }
    arena.nodes[nid].is_need_draw = true;
    arena.nodes[nid].is_icon = false;
    arena.nodes[nid].is_layout = false;
    arena.nodes[nid].is_shape = false;

    let mut resolved_icon: Option<(usize, usize)> =
        frame.resolved_icon.get().map(|(a, b)| (a as usize, b as usize));
    if !frame.resolved.get() {
        let found = arena.motions[inst_id]
            .file
            .find_icon_by_path(&frame.path);
        frame
            .resolved_icon
            .set(found.map(|(a, b)| (a as u32, b as u32)));
        frame.resolved.set(true);
        resolved_icon = found;
    }
    let mut current_sub: Option<SubMotionRef> = None;
    if resolved_icon.is_none()
        && (frame.is_sub_motion || frame.path.starts_with("motion/"))
    {
        let loc = engine.findmotion_by_name(&frame.path);
        if let (Some(f), Some(mi)) = (loc.file, loc.motion_idx) {
            current_sub = Some(SubMotionRef {
                file: f,
                motion_idx: mi,
            });
        }
    }
    arena.nodes[nid].current_sub = current_sub.clone();
    let path = frame.path.clone();
    if let Some((si, ii)) = resolved_icon {
        arena.nodes[nid].is_icon = true;
        let changed = arena.nodes[nid].ic != Some((si, ii));
        if changed {
            arena.nodes[nid].ic = Some((si, ii));
            arena.nodes[nid].ic_texture = None;
            let ic_data = {
                let inst = &arena.motions[inst_id];
                let src = &inst.file.sources[si];
                let ic = &src.icons[ii];
                (ic.width as f32, ic.height as f32, ic.origin_x as f32, ic.origin_y as f32)
            };
            arena.nodes[nid].width = ic_data.0;
            arena.nodes[nid].height = ic_data.1;
            arena.nodes[nid].origin_x = ic_data.2;
            arena.nodes[nid].origin_y = ic_data.3;
        }
        arena.nodes[nid].curr_bm = frame.bm as i8;
    } else if current_sub.is_some() || path == "layout" || path == "clip" {
        if path == "layout" && node_type == 1 {
            arena.nodes[nid].is_shape = true;
            arena.nodes[nid].is_need_draw = false;
            arena.nodes[nid].width = 16.0;
            arena.nodes[nid].height = 16.0;
            arena.nodes[nid].origin_x = 8.0;
            arena.nodes[nid].origin_y = 8.0;
        } else {
            arena.nodes[nid].is_layout = true;
            let n = &mut arena.nodes[nid];
            if n.width != lim.width || n.height != lim.height {
                n.width = lim.width;
                n.height = lim.height;
                n.origin_x = lim.origin_x;
                n.origin_y = lim.origin_y;
            }
        }
    } else {
        let mut token = path.split('/').next().unwrap_or("").to_string();
        if token == "src" {
            token = path.split('/').nth(1).unwrap_or("").to_string();
        }
        if token == "blank" {
            if frame.has_blank_region {
                let n = &mut arena.nodes[nid];
                n.width = frame.blank_w as f32;
                n.height = frame.blank_h as f32;
                n.origin_x = frame.blank_ox as f32;
                n.origin_y = frame.blank_oy as f32;
            } else {
                // "blank/W:H:OX:OY" (the blank token lives before the first '/')
                let rest: Vec<&str> = path.splitn(2, '/').nth(1).unwrap_or("").split(':').collect();
                let w: i32 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(0);
                let h: i32 = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let ox: i32 = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                let oy: i32 = rest.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
                let n = &mut arena.nodes[nid];
                if n.width != w as f32 || n.height != h as f32 {
                    n.width = w as f32;
                    n.height = h as f32;
                }
                n.origin_x = ox as f32;
                n.origin_y = oy as f32;
            }
        } else if token == "shape" {
            arena.nodes[nid].is_shape = true;
            arena.nodes[nid].is_need_draw = false;
            arena.nodes[nid].width = 16.0;
            arena.nodes[nid].height = 16.0;
            arena.nodes[nid].origin_x = 8.0;
            arena.nodes[nid].origin_y = 8.0;
        } else {
            let _ = krkr;
            arena.nodes[nid].is_need_draw = false;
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
    incoming: &[EmoteRenderMethod],
    lim: EmoteLimit,
) {
    let (mi, node_idx) = {
        let n = &arena.nodes[nid];
        (n.motion_inst, n.node_idx)
    };
    let file = arena.motions[mi].file.clone();
    let krkr = file.is_krkr();
    let motion_file = file.is_motion_file;
    let node_meta = match node_model(arena, mi, node_idx) {
        Some(n) => n.clone(),
        None => return,
    };
    arena.nodes[nid].curr_tick = tick;
    let clamp_static_tick = file.is_motion_file || !krkr;
    let frames_len = node_meta.frames.len();
    let mut curr_tick = tick;
    if clamp_static_tick
        && tick as f64 > model_motion_self_sync(arena, mi)
        && frames_len > 1
        && node_meta.frames[frames_len - 2].r#type == FRAME_TYPE_HOLD
        && node_meta.frames[frames_len - 1].r#type == FRAME_TYPE_EMPTY
    {
        curr_tick = model_motion_self_sync(arena, mi) as f32;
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
        check_draw_status(arena, engine, nid, curr_tick, incoming, lim, krkr);
        let n = &mut arena.nodes[nid];
        n.is_need_draw = true;
        n.is_layout = true;
        n.origin_x = lim.origin_x;
        n.origin_y = lim.origin_y;
        n.width = lim.width;
        n.height = lim.height;
    } else if node_meta.is_parameterized {
        if arena.motions[mi].parent_node.is_some() {
            let new_tick = motion_get_tick_by_idx(arena, engine, mi, node_meta.parameter_index);
            if new_tick >= 0.0 {
                check_draw_status(arena, engine, nid, new_tick, incoming, lim, krkr);
                arena.nodes[nid].curr_tick = new_tick;
                curr_tick = new_tick;
            } else {
                arena.nodes[nid].is_need_draw = false;
            }
        } else {
            arena.nodes[nid].is_need_draw = false;
        }
    } else {
        check_draw_status(arena, engine, nid, curr_tick, incoming, lim, krkr);
    }

    let mut render_method = incoming.to_vec();

    // stencil scope resolution
    let inherited = incoming.last().and_then(|m| m.stencil);
    let mut active_stencil = inherited;
    if node_meta.r#type == 12
        && !node_meta.stencil_mask_layers.is_empty()
        && arena.motions[mi].parent_node.is_some()
    {
        let mut mask_layers = Vec::new();
        for name in &node_meta.stencil_mask_layers {
            let midx = {
                let inst = &arena.motions[mi];
                inst.file.motions[inst.motion_idx].find_node(name)
            };
            if let Some(midx) = midx {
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
            let frame = fi.and_then(|i| node_meta.frames.get(i)).cloned();
            let next_frame = nfi.and_then(|i| node_meta.frames.get(i)).cloned();
            let frame = match frame {
                Some(f) => f,
                None => return,
            };
            let mut curr_coordx;
            let mut curr_coordy;
            let mut curr_coordz;
            let mut curr_opa;
            let mut curr_angle;
            let mut curr_sx;
            let mut curr_sy;
            let mut curr_zx;
            let mut curr_zy;
            let mut curr_ox;
            let mut curr_oy;
            let mut curr_time_offset;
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
            if let Some(nf) = next_frame.as_ref().filter(|_| emote_frame_interpolates(frame.r#type)) {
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
                n.curr_bp = curr_bp;
            }
            if !render_method.is_empty() && curr_coordz != 0.0 {
                render_method[0].attachMat = emote_translate(
                    &render_method[0].attachMat,
                    0.0,
                    0.0,
                    curr_coordz as f32,
                );
            }
            let is_shape = arena.nodes[nid].is_shape;
            if is_shape && frame.path.contains("shape/point") {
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
            render_method.push(emt);
        }
    }

    let fi = arena.nodes[nid].frame_idx;
    let frame_opt = fi.and_then(|i| node_meta.frames.get(i)).cloned();
    if engine.sampling_physics && frame_opt.is_some() && !node_meta.removed {
        engine_record_physics_anchor(arena, engine, nid, &render_method);
    }
    let is_shape = arena.nodes[nid].is_shape;
    if !engine.sampling_physics
        && is_shape
        && frame_opt.is_some()
        && !node_meta.removed
        && arena.motions[mi].parent_node.is_some()
        && !render_method.is_empty()
    {
        let frame = frame_opt.as_ref().unwrap();
        let mut shape_type = 2;
        if frame.path.contains("shape/circle") {
            shape_type = 1;
        } else if frame.path.contains("shape/point") {
            shape_type = 0;
        } else if frame.path.contains("shape/quad") {
            shape_type = 3;
        }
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
            &render_method,
            shape_type,
            &mut area.vertices,
            &mut area.indices,
        );
        let vw = if lim.view_w > 0.0 {
            lim.view_w
        } else {
            render_method.first().map(|m| m.width).unwrap_or(0.0)
        };
        let vh = if lim.view_h > 0.0 {
            lim.view_h
        } else {
            render_method.first().map(|m| m.height).unwrap_or(0.0)
        };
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
        arena.motions[mi].shape_areas.push(area);
    }

    let is_icon = arena.nodes[nid].is_icon;
    let is_need_draw = arena.nodes[nid].is_need_draw;
    if !engine.sampling_physics && is_icon && is_need_draw && !render_method.is_empty() {
        let mut div = node_meta.mesh_division;
        if div < 2 {
            if engine.adaptive_mesh_fallback {
                let (iw, ih) = {
                    let n = &arena.nodes[nid];
                    if let Some((si, ii)) = n.ic {
                        let ic = &arena.motions[mi].file.sources[si].icons[ii];
                        (ic.width, ic.height)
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
        let last_method = render_method.len() - 1;
        let mut geom_chain: Vec<EmoteRenderMethod> = Vec::with_capacity(render_method.len());
        for (idx, m) in render_method.iter().enumerate() {
            let affine = m.currCoordx != 0.0
                || m.currCoordy != 0.0
                || m.currAngle != 0.0
                || m.currZx != 1.0
                || m.currZy != 1.0
                || m.currSx != 0.0
                || m.currSy != 0.0;
            let filters_mask =
                (m.currInheritMask & K_EMOTE_LINEAR_INHERIT_MASK) != K_EMOTE_LINEAR_INHERIT_MASK;
            if idx == 0 || idx == last_method || m.r#type == 1 || affine || filters_mask {
                geom_chain.push(m.clone());
            }
        }
        let contains_mesh = geom_chain.iter().any(|m| m.r#type == 1);
        let n = &mut arena.nodes[nid];
        if contains_mesh {
            emote_build_subdiv_mesh(
                &geom_chain,
                div,
                div,
                &mut n.mesh_vertices,
                &mut n.mesh_indices,
            );
        } else {
            emote_build_rect_mesh(&geom_chain, &mut n.mesh_vertices, &mut n.mesh_indices);
        }
    } else {
        arena.nodes[nid].mesh_vertices.clear();
        arena.nodes[nid].mesh_indices.clear();
    }
    arena.nodes[nid].render_method = render_method.clone();

    // children + sub-motion recursion
    let child_tick = if krkr { tick } else { curr_tick };
    let owner_file = arena.motions[mi].file.clone();
    let _ = owner_file;
    let children = node_meta.children.clone();
    for ch in children {
        if let Some(child_id) = get_node_ref(arena, mi, ch) {
            let sub_lim = EmoteLimit {
                origin_x: arena.nodes[nid].origin_x,
                origin_y: arena.nodes[nid].origin_y,
                width: arena.nodes[nid].width,
                height: arena.nodes[nid].height,
                z_max: lim.z_max,
                view_w: lim.view_w,
                view_h: lim.view_h,
            };
            node_progress(arena, engine, child_id, child_tick, &render_method, sub_lim);
        }
    }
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
        if engine.motion_file_timing && arena.motions[mi].parent_node.is_some() {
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
        motion_progress(arena, engine, sub_id, sub_tick as f32, &render_method, sub_lim);
    }
}

fn engine_record_physics_anchor(
    arena: &PoseArena,
    engine: &mut EmoteEngine,
    nid: usize,
    chain: &[EmoteRenderMethod],
) {
    if chain.is_empty() {
        return;
    }
    let label = node_label(arena, nid);
    if !engine.physics.needsAnchor(&label) {
        return;
    }
    let (x, y) = emote_evaluate_surface_chain(chain, 0.5, 0.5);
    engine
        .physics
        .setAnchor(&label, Vector3::new(x as f64, -(y as f64), 0.0));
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
    if let Some(m) = n.render_method.first() {
        m.attachMat.m[3 * 4 + 2]
    } else {
        0.0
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
    let Some(inst) = arena.motions.get(inst_id) else {
        return;
    };
    if inst.node_slots.is_empty() {
        return;
    }
    let mut draw_list: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = inst.node_slots.clone();
    while let Some(nid) = stack.pop() {
        let Some(n) = arena.nodes.get(nid) else { continue };
        if n.current_sub.is_none() {
            draw_list.push(nid);
        } else if let Some(sub_id) = n.current_sub_inst {
            if let Some(sub) = arena.motions.get(sub_id) {
                for &s in &sub.node_slots {
                    stack.push(s);
                }
            }
        }
    }
    draw_list.sort_by(|&a, &b| {
        get_current_render_z(arena, a)
            .partial_cmp(&get_current_render_z(arena, b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for nid in draw_list {
        let drawn = node_draw(arena, host, target, lim, Some(mask_pool), nid, false);
        if let Some(n) = arena.nodes.get_mut(nid) {
            n.was_drawn = drawn;
        }
    }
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
    if !n.is_need_draw || !n.is_icon || n.render_method.is_empty() {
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
        let scope = n.render_method.last().and_then(|m| m.stencil);
        let mask = match (scope, mask_pool) {
            (Some(scope), Some(pool)) => resolve_mask(arena, pool, host, scope, lim, 0),
            _ => None,
        };
        host.set_target(target);
        host.set_mask(mask);
    }
    let mut total_opa = 1.0f32;
    if !as_mask {
        for m in &n.render_method {
            total_opa *= m.opa;
        }
    }
    let blend_mode = n.curr_bm as i32;
    let mut uniform_color = [0.0f32; 4];
    let mut color_modulation = [1.0f32; 4];
    let frame_opt = n
        .frame_idx
        .and_then(|i| node_meta.frames.get(i))
        .cloned();
    if let Some(frame) = frame_opt.as_ref() {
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
    if depth > 8 {
        return None;
    }
    let scope = arena.scopes.get(&scope_id)?;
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
            s = arena.scopes.get(&id).and_then(|sc| sc.parent);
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
    let layers = arena.scopes.get(&scope_id).map(|s| s.mask_layers.clone()).unwrap_or_default();
    for layer_nid in layers {
        if node_draw(arena, host, chosen_target, lim, None, layer_nid, true) {
            drawn = true;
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
