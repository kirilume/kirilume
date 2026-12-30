//! Shared E-mote animation data model (`engine/common/emote/emote_file.*`).
//!
//! Port of the PSB-backed model parser consumed by both the krkr emote
//! player and the artemis runtime: metadata, motions/nodes/frames, timelines,
//! sources/icons and atlas/icon decoding.

#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bc7::bc7_decode_image;
use crate::psb::{decode_bc3, Kind, PsbReader, PsbCipher};

// ---------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------

pub fn clean_name_str(s: &str) -> &str {
    match s.find('\0') {
        Some(i) => &s[..i],
        None => s,
    }
}

pub fn clean_name(s: &str) -> String {
    clean_name_str(s).to_string()
}

fn to_double_opt(s: Option<String>, dflt: f64) -> f64 {
    let Some(s) = s else { return dflt };
    if s.is_empty() {
        return dflt;
    }
    match s.trim().parse::<f64>() {
        Ok(v) if s.trim().len() == s.len() => v,
        _ => {
            // C++ std::stod allows leading whitespace/trailing rejection
            match s.parse::<f64>() {
                Ok(v) => v,
                Err(_) => dflt,
            }
        }
    }
}

fn kind_is_objects(psb: &PsbReader, off: u32) -> bool {
    psb.kind_at(off) == Kind::Objects
}

// ---------------------------------------------------------------------------
// model
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SpecKind {
    Unknown,
    Krkr,
    Win,
    Common,
}

#[derive(Clone, Debug)]
pub struct EmoteVar {
    pub id: String,
    pub range_begin: f64,
    pub range_end: f64,
    pub division: f64,
}

impl Default for EmoteVar {
    fn default() -> Self {
        EmoteVar {
            id: String::new(),
            range_begin: 0.0,
            range_end: 1.0,
            division: 0.0,
        }
    }
}

impl EmoteVar {
    pub fn trans_to_tick(&self, v: f64) -> f64 {
        let span = self.range_end - self.range_begin;
        if !v.is_finite() || !span.is_finite() || span == 0.0 || !self.division.is_finite() {
            return 0.0;
        }
        let pos = ((v - self.range_begin) / span).clamp(0.0, 1.0);
        let axis = if self.division > 0.0 { self.division } else { 0.0 };
        pos * axis
    }
}

pub const FRAME_TYPE_EMPTY: i32 = 0;
pub const FRAME_TYPE_HOLD: i32 = 2;
pub const FRAME_TYPE_LINEAR: i32 = 3;

pub fn emote_frame_interpolates(t: i32) -> bool {
    t == FRAME_TYPE_LINEAR
}

/// Precomputed frame path classification (constant for the lifetime of the
/// loaded file). Avoids re-parsing strings for every node on every frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EmoteFrameKind {
    #[default]
    None,
    Icon,
    SubMotion,
    Layout,
    Clip,
    Blank,
    Shape,
}

#[derive(Clone, Debug)]
pub struct EmoteFrame {
    pub time: f64,
    pub r#type: i32,
    pub has_content: bool,
    pub src: String,
    pub icon: String,
    pub path: String,
    pub mask: i64,
    pub has_coord: bool,
    pub coord_x: f64,
    pub coord_y: f64,
    pub coord_z: f64,
    pub has_angle: bool,
    pub angle: f64,
    pub sx: f64,
    pub sy: f64,
    pub zx: f64,
    pub zy: f64,
    pub ox: f64,
    pub oy: f64,
    pub opa: f64,
    pub opa_raw: f64,
    pub has_opa: bool,
    pub time_offset: f64,
    pub is_sub_motion: bool,
    pub sub_object: String,
    pub sub_motion: String,
    pub has_bp: bool,
    pub bp: [f32; 32],
    pub bm: i32,
    pub color: i64,
    pub has_color: bool,
    pub has_zcc: bool,
    pub zcc_c: [f64; 2],
    pub zcc_x: [f64; 4],
    pub zcc_y: [f64; 4],
    pub has_ccc: bool,
    pub ccc_c: [f64; 2],
    pub ccc_x: [f64; 4],
    pub ccc_y: [f64; 4],
    pub has_cc: bool,
    pub cc_c: [f64; 2],
    pub cc_x: [f64; 4],
    pub cc_y: [f64; 4],
    pub has_blank_region: bool,
    pub blank_w: f64,
    pub blank_h: f64,
    pub blank_ox: f64,
    pub blank_oy: f64,
    // C++ caches resolved icon/source pointers on mutable frames; keep the
    // source/icon indices instead (same file scope).
    pub resolved: Cell<bool>,
    pub resolved_icon: Cell<Option<(u32, u32)>>,
    /// Precomputed path classification (see `EmoteFile::finalize_frames`).
    pub kind: EmoteFrameKind,
    /// Precomputed shape kind: 0 point, 1 circle, 2 default quad, 3 quad.
    pub shape_type: i32,
}

impl Default for EmoteFrame {
    fn default() -> Self {
        let mut bp = [0.0f32; 32];
        for gy in 0..4 {
            for gx in 0..4 {
                bp[(gy * 4 + gx) * 2] = gx as f32 / 3.0;
                bp[(gy * 4 + gx) * 2 + 1] = gy as f32 / 3.0;
            }
        }
        EmoteFrame {
            time: 0.0,
            r#type: 0,
            has_content: false,
            src: String::new(),
            icon: String::new(),
            path: String::new(),
            mask: 0,
            has_coord: false,
            coord_x: 0.0,
            coord_y: 0.0,
            coord_z: 0.0,
            has_angle: false,
            angle: 0.0,
            sx: 0.0,
            sy: 0.0,
            zx: 1.0,
            zy: 1.0,
            ox: 0.0,
            oy: 0.0,
            opa: 1.0,
            opa_raw: 1.0,
            has_opa: false,
            time_offset: 0.0,
            is_sub_motion: false,
            sub_object: String::new(),
            sub_motion: String::new(),
            has_bp: false,
            bp,
            bm: 0,
            color: 0,
            has_color: false,
            has_zcc: false,
            zcc_c: [0.0; 2],
            zcc_x: [0.0; 4],
            zcc_y: [0.0; 4],
            has_ccc: false,
            ccc_c: [0.0; 2],
            ccc_x: [0.0; 4],
            ccc_y: [0.0; 4],
            has_cc: false,
            cc_c: [0.0; 2],
            cc_x: [0.0; 4],
            cc_y: [0.0; 4],
            has_blank_region: false,
            blank_w: 0.0,
            blank_h: 0.0,
            blank_ox: 0.0,
            blank_oy: 0.0,
            resolved: Cell::new(false),
            resolved_icon: Cell::new(None),
            kind: EmoteFrameKind::None,
            shape_type: 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EmoteNode {
    pub label: String,
    pub r#type: i32,
    pub children: Vec<usize>,
    pub frames: Vec<EmoteFrame>,
    pub is_parameterized: bool,
    pub parameter_index: i32,
    pub inherit_mask: u32,
    pub mesh_combine: i32,
    pub mesh_division: i32,
    pub mesh_transform: i32,
    pub mesh_sync_child_mask: u32,
    pub transform_order: [i32; 4],
    pub removed: bool,
    pub is_mask_node: bool,
    pub stencil_mask_layers: Vec<String>,
    pub stencil_type: i32,
}

impl Default for EmoteNode {
    fn default() -> Self {
        EmoteNode {
            label: String::new(),
            r#type: 0,
            children: Vec::new(),
            frames: Vec::new(),
            is_parameterized: false,
            parameter_index: -1,
            inherit_mask: 0x20007FC,
            mesh_combine: 0,
            mesh_division: 0,
            mesh_transform: 0,
            mesh_sync_child_mask: 0,
            transform_order: [0, 1, 2, 3],
            removed: false,
            is_mask_node: false,
            stencil_mask_layers: Vec::new(),
            stencil_type: 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EmoteMotion {
    pub name: String,
    pub last_time: f64,
    pub loop_time: f64,
    pub layer: Vec<usize>,
    pub draw_order: Vec<usize>,
    pub node_list_dfs: Vec<usize>,
    pub nodes: Vec<EmoteNode>,
    pub parameter: Vec<EmoteVar>,
    pub is_parameterized: bool,
    pub parameter_index: i32,
    pub self_sync_time: f64,
    pub sync_time: f64,
}

impl EmoteMotion {
    pub fn ordered_nodes(&self) -> &[usize] {
        if self.draw_order.is_empty() {
            &self.node_list_dfs
        } else {
            &self.draw_order
        }
    }
    pub fn find_node(&self, label: &str) -> Option<usize> {
        self.ordered_nodes()
            .iter()
            .copied()
            .find(|&i| self.nodes.get(i).map(|n| n.label == label).unwrap_or(false))
    }
}

#[derive(Clone, Debug, Default)]
pub struct EmoteObject {
    pub name: String,
    pub r#type: i32,
    pub motions: Vec<(String, usize)>,
}

#[derive(Clone, Debug, Default)]
pub struct TimeVarFrame {
    pub time: f64,
    pub r#type: i32,
    pub has_content: bool,
    pub easing: f64,
    pub value: f64,
}

#[derive(Clone, Debug, Default)]
pub struct TimeVar {
    pub label: String,
    pub frames: Vec<TimeVarFrame>,
}

#[derive(Clone, Debug, Default)]
pub struct EmoteTimeline {
    pub label: String,
    pub diff: i32,
    pub last_time: i32,
    pub loop_begin: i32,
    pub loop_end: i32,
    pub variables: Vec<TimeVar>,
}

#[derive(Clone, Debug)]
pub struct EmoteIcon {
    pub name: String,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub origin_x: f64,
    pub origin_y: f64,
    pub attr: i32,
    pub zorder: i32,
    pub compress: String,
    pub pixel_chunk: i32,
    pub pixel_extra: bool,
    pub pal_chunk: i32,
    pub pal_extra: bool,
    pub has_pal: bool,
    pub has_clip: bool,
    pub clip_bottom: f64,
    pub clip_left: f64,
    pub clip_right: f64,
    pub clip_top: f64,
}

impl Default for EmoteIcon {
    fn default() -> Self {
        EmoteIcon {
            name: String::new(),
            left: 0.0,
            top: 0.0,
            width: 0.0,
            height: 0.0,
            origin_x: 0.0,
            origin_y: 0.0,
            attr: 0,
            zorder: 0,
            compress: String::new(),
            pixel_chunk: -1,
            pixel_extra: false,
            pal_chunk: -1,
            pal_extra: false,
            has_pal: false,
            has_clip: false,
            clip_bottom: 0.0,
            clip_left: 0.0,
            clip_right: 0.0,
            clip_top: 0.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EmoteSource {
    pub name: String,
    pub r#type: i32,
    pub texture_type: String,
    pub texture_width: i32,
    pub texture_height: i32,
    pub pixel_chunk: i32,
    pub pixel_extra: bool,
    pub icons: Vec<EmoteIcon>,
    pub rgba: RefCell<Vec<u8>>,
    pub rgba_decoded: Cell<bool>,
}

impl Default for EmoteSource {
    fn default() -> Self {
        EmoteSource {
            name: String::new(),
            r#type: 0,
            texture_type: String::new(),
            texture_width: 0,
            texture_height: 0,
            pixel_chunk: -1,
            pixel_extra: false,
            icons: Vec::new(),
            rgba: RefCell::new(Vec::new()),
            rgba_decoded: Cell::new(false),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EyeControl {
    pub label: String,
    pub begin_frame: f64,
    pub end_frame: f64,
    pub blink_frame_count: f64,
    pub blink_interval_min: f64,
    pub blink_interval_max: f64,
    pub enabled: bool,
    pub blink_enabled: bool,
    pub has_end_frame: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EyebrowControl {
    pub label: String,
    pub begin_frame: f64,
    pub end_frame: f64,
}

#[derive(Clone, Debug, Default)]
pub struct SelectorOption {
    pub label: String,
    pub off_value: f64,
    pub on_value: f64,
}

#[derive(Clone, Debug, Default)]
pub struct SelectorControl {
    pub label: String,
    pub options: Vec<SelectorOption>,
}

#[derive(Clone, Debug, Default)]
pub struct PixelMarker {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
    pub eye: f64,
    pub mouth: f64,
    pub bust: f64,
}

#[derive(Clone, Debug, Default)]
pub struct StereovisionProfile {
    pub dist_e2d: f64,
    pub dist_eye: f64,
    pub eye_angle_ltd: f64,
    pub f_level: f64,
    pub fov: f64,
    pub len_disp: f64,
}

#[derive(Clone, Debug, Default)]
pub struct EmoteBustRule {
    pub label: String,
    pub base_layer: String,
    pub var_lr: String,
    pub var_ud: String,
    pub enabled: bool,
    pub friction: f64,
    pub gravity: f64,
    pub spring: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub ofs: f64,
    pub op: [f64; 3],
    pub p: [f64; 3],
    pub pv: [f64; 3],
}

#[derive(Clone, Debug, Default)]
pub struct EmoteChainSegment {
    pub bp: [f64; 3],
    pub p: [f64; 3],
    pub pv: [f64; 3],
    pub scale_x: f64,
    pub scale_y: f64,
    pub length: f64,
}

#[derive(Clone, Debug, Default)]
pub struct EmoteChainRule {
    pub label: String,
    pub base_layer: String,
    pub var_lr: String,
    pub var_lrm: String,
    pub var_ud: String,
    pub enabled: bool,
    pub b_rate: f64,
    pub gravity: f64,
    pub friction_x: f64,
    pub friction_y: f64,
    pub bend_spd: f64,
    pub bend_vol: f64,
    pub bend_r: f64,
    pub bend_s: f64,
    pub ofs: f64,
    pub ud_eft: f64,
    pub v_bound: f64,
    pub op: [f64; 3],
    pub segments: Vec<EmoteChainSegment>,
}

// ---------------------------------------------------------------------------
// EmoteFile
// ---------------------------------------------------------------------------

pub struct EmoteFile {
    pub spec: SpecKind,
    pub version: f64,
    pub screen_x: i32,
    pub screen_y: i32,
    pub screen_width: i32,
    pub screen_height: i32,
    pub marker: PixelMarker,
    pub chara_height: f64,
    pub scale: f64,
    pub z_max: f32,
    pub sync_time: f32,
    pub base_chara: String,
    pub base_motion: String,
    pub objects: Vec<EmoteObject>,
    pub motions: Vec<EmoteMotion>,
    pub timelines: Vec<EmoteTimeline>,
    pub variable_names: Vec<String>,
    pub variable_defaults: HashMap<String, f64>,
    pub body_ud_to_move_ud: bool,
    pub is_motion_file: bool,
    pub is_mirror: bool,
    pub eye_controls: Vec<EyeControl>,
    pub eyebrow_controls: Vec<EyebrowControl>,
    pub instant_variables: Vec<String>,
    pub selectors: Vec<SelectorControl>,
    pub stereovision: StereovisionProfile,
    pub bust_controls: Vec<EmoteBustRule>,
    pub hair_controls: Vec<EmoteChainRule>,
    pub parts_controls: Vec<EmoteChainRule>,
    pub source_order: Vec<String>,
    pub sources: Vec<EmoteSource>,

    psb: Rc<PsbReader>,
    uid: u64,
    pending_removals: Vec<(String, String, String, f64)>,
    runtime_variables: RefCell<HashMap<String, f32>>,
    decoded_icons: RefCell<HashMap<(usize, usize), Rc<Vec<u8>>>>,
    object_parameter_index: HashMap<String, Vec<usize>>,
    parameter_index: HashMap<String, Vec<usize>>,
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

impl Default for EmoteFile {
    fn default() -> Self {
        Self::new()
    }
}

impl EmoteFile {
    pub fn new() -> Self {
        EmoteFile {
            spec: SpecKind::Unknown,
            version: 0.0,
            screen_x: 0,
            screen_y: 0,
            screen_width: 0,
            screen_height: 0,
            marker: PixelMarker::default(),
            chara_height: 0.0,
            scale: 1.0,
            z_max: 0.0,
            sync_time: 0.0,
            base_chara: String::new(),
            base_motion: String::new(),
            objects: Vec::new(),
            motions: Vec::new(),
            timelines: Vec::new(),
            variable_names: Vec::new(),
            variable_defaults: HashMap::new(),
            body_ud_to_move_ud: false,
            is_motion_file: false,
            is_mirror: false,
            eye_controls: Vec::new(),
            eyebrow_controls: Vec::new(),
            instant_variables: Vec::new(),
            selectors: Vec::new(),
            stereovision: StereovisionProfile::default(),
            bust_controls: Vec::new(),
            hair_controls: Vec::new(),
            parts_controls: Vec::new(),
            source_order: Vec::new(),
            sources: Vec::new(),
            psb: Rc::new(PsbReader::new()),
            uid: 0,
            pending_removals: Vec::new(),
            runtime_variables: RefCell::new(HashMap::new()),
            decoded_icons: RefCell::new(HashMap::new()),
            object_parameter_index: HashMap::new(),
            parameter_index: HashMap::new(),
        }
    }

    pub fn uid(&self) -> u64 {
        self.uid
    }
    pub fn psb(&self) -> &PsbReader {
        &self.psb
    }
    pub fn is_krkr(&self) -> bool {
        self.spec == SpecKind::Krkr
    }
    pub fn color_type(&self) -> u8 {
        if self.spec == SpecKind::Common {
            1
        } else {
            0
        }
    }

    pub fn load(&mut self, data: &[u8], verify_header_checksum: bool) -> Result<(), String> {
        self.runtime_variables.borrow_mut().clear();
        self.decoded_icons.borrow_mut().clear();
        let mut psb_reader = PsbReader::new();
        psb_reader.load(data, verify_header_checksum)?;
        self.psb = Rc::new(psb_reader);
        let psb = self.psb.clone();
        let root = psb.root_offset();
        if psb.kind_at(root) != Kind::Objects {
            return Err("emote: root is not an object".into());
        }
        let off = psb
            .object_member(root, "spec")
            .ok_or_else(|| "emote: missing spec".to_string())?;
        let s = psb
            .read_string(off)
            .ok_or_else(|| "emote: bad spec".to_string())?;
        self.spec = match s.as_str() {
            "krkr" => SpecKind::Krkr,
            "win" => SpecKind::Win,
            "common" => SpecKind::Common,
            _ => return Err("emote: unknown spec".into()),
        };
        if let Some(v) = psb.object_member(root, "version") {
            if let Some(vs) = psb.read_string(v) {
                self.version = to_double_opt(Some(vs), 0.0);
            }
        }
        if let Some(off) = psb.object_member(root, "screenSize") {
            let mut w = 0.0;
            let mut h = 0.0;
            let mut ox = 0.0;
            let mut oy = 0.0;
            let get = |k: &str, out: &mut f64| {
                if let Some(o) = psb.object_member(off, k) {
                    if let Some(d) = psb.read_double(o) {
                        *out = d;
                    }
                }
            };
            get("width", &mut w);
            get("height", &mut h);
            get("originX", &mut ox);
            get("originY", &mut oy);
            self.screen_width = w as i32;
            self.screen_height = h as i32;
            self.screen_x = ox as i32;
            self.screen_y = oy as i32;
        }
        if let Some(off) = psb.object_member(root, "metadata") {
            if kind_is_objects(&psb, off) {
                self.parse_metadata(off)?;
            } else {
                self.is_motion_file = true;
            }
        } else {
            self.is_motion_file = true;
        }
        if let Some(off) = psb.object_member(root, "stereovisionProfile") {
            if kind_is_objects(&psb, off) {
                let get = |k: &str, out: &mut f64| {
                    if let Some(o) = psb.object_member(off, k) {
                        if let Some(d) = psb.read_double(o) {
                            *out = d;
                        }
                    }
                };
                get("dist_e2d", &mut self.stereovision.dist_e2d);
                get("dist_eye", &mut self.stereovision.dist_eye);
                get("eye_angle_ltd", &mut self.stereovision.eye_angle_ltd);
                get("f_level", &mut self.stereovision.f_level);
                get("fov", &mut self.stereovision.fov);
                get("len_disp", &mut self.stereovision.len_disp);
            }
        }
        if let Some(off) = psb.object_member(root, "object") {
            let (keys, vals) = psb
                .object_entries(off)
                .ok_or_else(|| "emote: bad objects".to_string())?;
            self.objects.reserve(keys.len());
            for (i, key) in keys.iter().enumerate() {
                let mut obj = EmoteObject {
                    name: key.clone(),
                    ..Default::default()
                };
                if let Some(t) = psb.object_member(vals[i], "type") {
                    if let Some(ti) = psb.read_int(t) {
                        obj.r#type = ti as i32;
                    }
                }
                if let Some(m) = psb.object_member(vals[i], "motion") {
                    if let Some((mkeys, mvals)) = psb.object_entries(m) {
                        for j in 0..mkeys.len() {
                            let midx = self.motions.len();
                            self.motions.push(EmoteMotion::default());
                            self.parse_motion(mvals[j], &obj.name, &mkeys[j])?;
                            obj.motions.push((mkeys[j].clone(), midx));
                        }
                    }
                }
                self.objects.push(obj);
            }
        }
        self.apply_attrcomp();
        // krkr syncTime pass
        let motion_count = self.motions.len();
        for mi in 0..motion_count {
            if self.motions[mi].is_parameterized {
                continue;
            }
            let mut visited = vec![false; motion_count];
            visited[mi] = true;
            let mut stack: Vec<(usize, usize)> = (0..self.motions[mi].nodes.len())
                .map(|i| (mi, i))
                .collect();
            while let Some((cm_i, node_i)) = stack.pop() {
                let cm = &self.motions[cm_i];
                if node_i >= cm.nodes.len() {
                    continue;
                }
                let node = &cm.nodes[node_i];
                let frames: Vec<(bool, f64, bool, String, String, bool)> = node
                    .frames
                    .iter()
                    .map(|f| {
                        (
                            f.has_content,
                            f.time,
                            f.is_sub_motion,
                            f.sub_object.clone(),
                            f.sub_motion.clone(),
                            node.is_parameterized,
                        )
                    })
                    .collect();
                for (has_content, f_time, is_sub, sub_obj, sub_mot, node_param) in frames {
                    if !has_content {
                        continue;
                    }
                    if !node_param && f_time > self.motions[mi].sync_time {
                        self.motions[mi].sync_time = f_time;
                    }
                    if !is_sub {
                        continue;
                    }
                    let sub = self.find_motion(&sub_obj, &sub_mot);
                    if sub < 0 || sub as usize >= motion_count || visited[sub as usize] {
                        continue;
                    }
                    visited[sub as usize] = true;
                    let sm_len = self.motions[sub as usize].nodes.len();
                    for n in 0..sm_len {
                        stack.push((sub as usize, n));
                    }
                }
            }
        }
        if let Some(off) = psb.object_member(root, "source") {
            let (keys, vals) = psb
                .object_entries(off)
                .ok_or_else(|| "emote: bad sources".to_string())?;
            for i in 0..keys.len() {
                self.source_order.push(keys[i].clone());
                self.parse_source(vals[i], &keys[i])?;
            }
        }
        for sel in &self.selectors {
            if sel.options.is_empty() {
                continue;
            }
            for (i, opt) in sel.options.iter().enumerate() {
                let v = if i == 0 { opt.on_value } else { opt.off_value };
                self.variable_defaults.insert(opt.label.clone(), v);
            }
        }
        {
            let has_param = |id: &str| {
                self.motions
                    .iter()
                    .any(|m| m.parameter.iter().any(|p| p.id == id))
            };
            self.body_ud_to_move_ud = !has_param("body_UD")
                && has_param("move_UD")
                && self.variable_defaults.contains_key("body_UD");
        }
        self.uid = NEXT_UID.fetch_add(1, Ordering::Relaxed);
        {
            let mut rv = self.runtime_variables.borrow_mut();
            for name in &self.variable_names {
                let v = self.variable_defaults.get(name).copied().unwrap_or(0.0);
                rv.insert(name.clone(), v as f32);
            }
        }
        self.build_parameter_index();
        self.finalize_frames();
        Ok(())
    }

    // -------- metadata --------

    fn parse_metadata(&mut self, off: u32) -> Result<(), String> {
        let psb = self.psb.clone();
        if let Some(b) = psb.object_member(off, "base") {
            if let Some(o) = psb.object_member(b, "chara") {
                if let Some(s) = psb.read_string(o) {
                    self.base_chara = s;
                }
            }
            if let Some(o) = psb.object_member(b, "motion") {
                if let Some(s) = psb.read_string(o) {
                    self.base_motion = s;
                }
            }
        }
        if let Some(o) = psb.object_member(off, "scale") {
            if let Some(d) = psb.read_double(o) {
                self.scale = d;
            }
        }
        if let Some(o) = psb.object_member(off, "charaProfile") {
            if let Some(h) = psb.object_member(o, "height") {
                if let Some(d) = psb.read_double(h) {
                    self.chara_height = d;
                }
            }
            if let Some(pm) = psb.object_member(o, "pixelMarker") {
                let get = |k: &str, out: &mut f64| {
                    if let Some(p) = psb.object_member(pm, k) {
                        if let Some(d) = psb.read_double(p) {
                            *out = d;
                        }
                    }
                };
                get("boundsTop", &mut self.marker.top);
                get("boundsBottom", &mut self.marker.bottom);
                get("boundsLeft", &mut self.marker.left);
                get("boundsRight", &mut self.marker.right);
                get("eye", &mut self.marker.eye);
                get("mouth", &mut self.marker.mouth);
                get("bust", &mut self.marker.bust);
            }
        }
        // timelineControl
        if let Some(o) = psb.object_member(off, "timelineControl") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    self.parse_timeline(it)?;
                }
            }
        }
        if let Some(o) = psb.object_member(off, "variableList") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    if let Some(l) = psb.object_member(it, "label") {
                        if let Some(s) = psb.read_string(l) {
                            self.variable_names.push(s.clone());
                            self.variable_defaults.insert(s, 0.0);
                        }
                    }
                }
            }
        }
        if let Some(o) = psb.object_member(off, "eyeControl") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let mut c = EyeControl {
                        enabled: true,
                        blink_enabled: true,
                        ..Default::default()
                    };
                    if let Some(l) = psb.object_member(it, "label") {
                        if let Some(s) = psb.read_string(l) {
                            c.label = s;
                        }
                    }
                    let get = |k: &str, out: &mut f64| {
                        if let Some(o) = psb.object_member(it, k) {
                            if let Some(d) = psb.read_double(o) {
                                *out = d;
                            }
                        }
                    };
                    get("beginFrame", &mut c.begin_frame);
                    get("endFrame", &mut c.end_frame);
                    c.has_end_frame = psb.object_member(it, "endFrame").is_some();
                    get("blinkFrameCount", &mut c.blink_frame_count);
                    get("blinkIntervalMin", &mut c.blink_interval_min);
                    get("blinkIntervalMax", &mut c.blink_interval_max);
                    let flag = |k: &str, out: &mut bool| {
                        if let Some(o) = psb.object_member(it, k) {
                            let mut v = 1i64;
                            if let Some(x) = psb.read_int(o) {
                                v = x;
                            }
                            *out = v != 0;
                        }
                    };
                    flag("enabled", &mut c.enabled);
                    flag("blinkEnabled", &mut c.blink_enabled);
                    self.eye_controls.push(c);
                }
            }
        }
        if let Some(o) = psb.object_member(off, "eyebrowControl") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let mut c = EyebrowControl::default();
                    let get = |k: &str, out: &mut f64| {
                        if let Some(o) = psb.object_member(it, k) {
                            if let Some(d) = psb.read_double(o) {
                                *out = d;
                            }
                        }
                    };
                    if let Some(l) = psb.object_member(it, "label") {
                        if let Some(s) = psb.read_string(l) {
                            c.label = s;
                        }
                    }
                    get("beginFrame", &mut c.begin_frame);
                    if psb.object_member(it, "endFrame").is_some() {
                        get("endFrame", &mut c.end_frame);
                    } else {
                        c.end_frame = c.begin_frame;
                    }
                    self.eyebrow_controls.push(c);
                }
            }
        }
        // physics rules
        let member_of = |o: u32, k: &str| psb.object_member(o, k);
        let num_of = |o: u32, k: &str, out: &mut f64| {
            if let Some(v) = member_of(o, k) {
                if let Some(d) = psb.read_double(v) {
                    *out = d;
                }
            }
        };
        let str_of = |o: u32, k: &str, out: &mut String| {
            if let Some(v) = member_of(o, k) {
                if let Some(s) = psb.read_string(v) {
                    *out = s;
                }
            }
        };
        let bool_of = |o: u32, k: &str, out: &mut bool, dflt: bool| {
            *out = dflt;
            if let Some(v) = member_of(o, k) {
                let mut d = if dflt { 1.0 } else { 0.0 };
                if let Some(x) = psb.read_double(v) {
                    d = x;
                }
                *out = d != 0.0;
            }
        };
        let vec3_of = |o: u32, k: &str, v: &mut [f64; 3]| {
            let Some(m) = member_of(o, k) else { return };
            if psb.kind_at(m) != Kind::Objects {
                return;
            }
            if let Some(c) = psb.object_member(m, "x") {
                if let Some(d) = psb.read_double(c) {
                    v[0] = d;
                }
            }
            if let Some(c) = psb.object_member(m, "y") {
                if let Some(d) = psb.read_double(c) {
                    v[1] = d;
                }
            }
            if let Some(c) = psb.object_member(m, "z") {
                if let Some(d) = psb.read_double(c) {
                    v[2] = d;
                }
            }
        };
        if let Some(o) = psb.object_member(off, "bustControl") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let mut r = EmoteBustRule {
                        enabled: true,
                        friction: 0.125,
                        gravity: 0.3,
                        spring: 0.03125,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        ..Default::default()
                    };
                    str_of(it, "label", &mut r.label);
                    str_of(it, "baseLayer", &mut r.base_layer);
                    str_of(it, "var_lr", &mut r.var_lr);
                    str_of(it, "var_ud", &mut r.var_ud);
                    bool_of(it, "enabled", &mut r.enabled, true);
                    num_of(it, "friction", &mut r.friction);
                    num_of(it, "gravity", &mut r.gravity);
                    num_of(it, "spring", &mut r.spring);
                    num_of(it, "scale_x", &mut r.scale_x);
                    num_of(it, "scale_y", &mut r.scale_y);
                    if let Some(prm) = member_of(it, "param") {
                        if psb.kind_at(prm) == Kind::Objects {
                            num_of(prm, "ofs", &mut r.ofs);
                            vec3_of(prm, "op", &mut r.op);
                            vec3_of(prm, "p", &mut r.p);
                            vec3_of(prm, "pv", &mut r.pv);
                        }
                    }
                    self.bust_controls.push(r);
                }
            }
        }
        let parse_chains = |key: &str| -> Vec<EmoteChainRule> {
            let mut out = Vec::new();
            let Some(o) = psb.object_member(off, key) else {
                return out;
            };
            let Some(items) = psb.list_items(o) else {
                return out;
            };
            for it in items {
                if psb.kind_at(it) != Kind::Objects {
                    continue;
                }
                let mut r = EmoteChainRule {
                    enabled: true,
                    b_rate: 0.00390625,
                    gravity: 0.5,
                    friction_x: 0.03125,
                    friction_y: 0.09375,
                    v_bound: 1.0,
                    ..Default::default()
                };
                str_of(it, "label", &mut r.label);
                str_of(it, "baseLayer", &mut r.base_layer);
                str_of(it, "var_lr", &mut r.var_lr);
                str_of(it, "var_lrm", &mut r.var_lrm);
                str_of(it, "var_ud", &mut r.var_ud);
                bool_of(it, "enabled", &mut r.enabled, true);
                num_of(it, "b_rate", &mut r.b_rate);
                num_of(it, "gravity", &mut r.gravity);
                num_of(it, "friction_x", &mut r.friction_x);
                num_of(it, "friction_y", &mut r.friction_y);
                num_of(it, "bend_spd", &mut r.bend_spd);
                num_of(it, "bend_vol", &mut r.bend_vol);
                num_of(it, "ud_eft", &mut r.ud_eft);
                num_of(it, "v_bound", &mut r.v_bound);
                let mut sx = Vec::new();
                let mut sy = Vec::new();
                let mut ln = Vec::new();
                if let Some(v) = member_of(it, "scale_x") {
                    sx = psb.list_items(v).unwrap_or_default();
                }
                if let Some(v) = member_of(it, "scale_y") {
                    sy = psb.list_items(v).unwrap_or_default();
                }
                if let Some(v) = member_of(it, "length") {
                    ln = psb.list_items(v).unwrap_or_default();
                }
                if let Some(prm) = member_of(it, "param") {
                    if psb.kind_at(prm) == Kind::Objects {
                        num_of(prm, "ofs", &mut r.ofs);
                        num_of(prm, "bendR", &mut r.bend_r);
                        num_of(prm, "bendS", &mut r.bend_s);
                        vec3_of(prm, "op", &mut r.op);
                        let bp = psb
                            .object_member(prm, "bp")
                            .and_then(|v| psb.list_items(v))
                            .unwrap_or_default();
                        let pp = psb
                            .object_member(prm, "p")
                            .and_then(|v| psb.list_items(v))
                            .unwrap_or_default();
                        let pv = psb
                            .object_member(prm, "pv")
                            .and_then(|v| psb.list_items(v))
                            .unwrap_or_default();
                        let n = bp
                            .len()
                            .min(pp.len())
                            .min(pv.len())
                            .min(sx.len())
                            .min(sy.len())
                            .min(ln.len());
                        let vec_at = |l: &[u32], i: usize, o: &mut [f64; 3]| {
                            if i >= l.len() || psb.kind_at(l[i]) != Kind::Objects {
                                return;
                            }
                            if let Some(c) = psb.object_member(l[i], "x") {
                                if let Some(d) = psb.read_double(c) {
                                    o[0] = d;
                                }
                            }
                            if let Some(c) = psb.object_member(l[i], "y") {
                                if let Some(d) = psb.read_double(c) {
                                    o[1] = d;
                                }
                            }
                            if let Some(c) = psb.object_member(l[i], "z") {
                                if let Some(d) = psb.read_double(c) {
                                    o[2] = d;
                                }
                            }
                        };
                        for i in 0..n {
                            let mut seg = EmoteChainSegment {
                                scale_x: 1.0,
                                scale_y: 1.0,
                                ..Default::default()
                            };
                            vec_at(&bp, i, &mut seg.bp);
                            vec_at(&pp, i, &mut seg.p);
                            vec_at(&pv, i, &mut seg.pv);
                            if let Some(d) = psb.read_double(sx[i]) {
                                seg.scale_x = d;
                            }
                            if let Some(d) = psb.read_double(sy[i]) {
                                seg.scale_y = d;
                            }
                            if let Some(d) = psb.read_double(ln[i]) {
                                seg.length = d;
                            }
                            r.segments.push(seg);
                        }
                    }
                }
                out.push(r);
            }
            out
        };
        self.hair_controls = parse_chains("hairControl");
        self.parts_controls = parse_chains("partsControl");
        if let Some(o) = psb.object_member(off, "instantVariableList") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if let Some(s) = psb.read_string(it) {
                        self.instant_variables.push(clean_name(&s));
                    }
                }
            }
        }
        if let Some(o) = psb.object_member(off, "mirror") {
            if let Some(v) = psb.read_int(o) {
                if v == 1 {
                    self.is_mirror = true;
                }
            }
        }
        if let Some(o) = psb.object_member(off, "attrcomp") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let Some(data) = psb.object_member(it, "data") else {
                        continue;
                    };
                    let Some(removes) = psb
                        .object_member(data, "remove")
                        .and_then(|r| psb.list_items(r))
                    else {
                        continue;
                    };
                    for ro in removes {
                        if psb.kind_at(ro) != Kind::Objects {
                            continue;
                        }
                        let mut value = 0.0;
                        if let Some(v) = psb.object_member(ro, "value") {
                            if let Some(d) = psb.read_double(v) {
                                value = d;
                            }
                        }
                        let mut chara = String::new();
                        let mut motion = String::new();
                        let mut layer = String::new();
                        if let Some(id) = psb.object_member(ro, "id") {
                            if psb.kind_at(id) == Kind::Objects {
                                if let Some(v) = psb.object_member(id, "chara") {
                                    if let Some(s) = psb.read_string(v) {
                                        chara = s;
                                    }
                                }
                                if let Some(v) = psb.object_member(id, "motion") {
                                    if let Some(s) = psb.read_string(v) {
                                        motion = s;
                                    }
                                }
                                if let Some(v) = psb.object_member(id, "layer") {
                                    if let Some(s) = psb.read_string(v) {
                                        layer = s;
                                    }
                                }
                            }
                        }
                        self.pending_removals.push((chara, motion, layer, value));
                    }
                }
            }
        }
        if let Some(o) = psb.object_member(off, "selectorControl") {
            if let Some(items) = psb.list_items(o) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let mut c = SelectorControl::default();
                    if let Some(l) = psb.object_member(it, "label") {
                        if let Some(s) = psb.read_string(l) {
                            c.label = s;
                        }
                    }
                    if let Some(ol) = psb.object_member(it, "optionList") {
                        if let Some(opts) = psb.list_items(ol) {
                            for oo in opts {
                                if psb.kind_at(oo) != Kind::Objects {
                                    continue;
                                }
                                let mut so = SelectorOption {
                                    off_value: 1.0,
                                    on_value: 0.0,
                                    ..Default::default()
                                };
                                if let Some(l) = psb.object_member(oo, "label") {
                                    if let Some(s) = psb.read_string(l) {
                                        so.label = s;
                                    }
                                }
                                if let Some(v) = psb.object_member(oo, "offValue") {
                                    if let Some(d) = psb.read_double(v) {
                                        so.off_value = d;
                                    }
                                }
                                if let Some(v) = psb.object_member(oo, "onValue") {
                                    if let Some(d) = psb.read_double(v) {
                                        so.on_value = d;
                                    }
                                }
                                c.options.push(so);
                            }
                        }
                    }
                    self.selectors.push(c);
                }
            }
        }
        Ok(())
    }

    /// Resolve every frame's icon lookup and path classification once at load
    /// time. Runtime pose solving then only branches on the cached enum.
    fn finalize_frames(&mut self) {
        struct FrameInfo {
            icon: Option<(u32, u32)>,
            kind: EmoteFrameKind,
            shape_type: i32,
            bw: f64,
            bh: f64,
            box_: f64,
            boy: f64,
        }
        let mut updates: Vec<FrameInfo> = Vec::new();
        for m in self.motions.iter() {
            for n in m.nodes.iter() {
                for f in n.frames.iter() {
                    let icon = self.find_icon_by_path(&f.path);
                    let path = f.path.as_str();
                    let mut bw = f.blank_w;
                    let mut bh = f.blank_h;
                    let mut box_ = f.blank_ox;
                    let mut boy = f.blank_oy;
                    let kind = if icon.is_some() {
                        EmoteFrameKind::Icon
                    } else if f.is_sub_motion || path.starts_with("motion/") {
                        EmoteFrameKind::SubMotion
                    } else if path == "layout" {
                        EmoteFrameKind::Layout
                    } else if path == "clip" {
                        EmoteFrameKind::Clip
                    } else {
                        let mut token = path.split('/').next().unwrap_or("");
                        if token == "src" {
                            token = path.split('/').nth(1).unwrap_or("");
                        }
                        if token == "blank" {
                            if !f.has_blank_region {
                                let rest: Vec<&str> = path
                                    .splitn(2, '/')
                                    .nth(1)
                                    .unwrap_or("")
                                    .split(':')
                                    .collect();
                                bw = rest
                                    .first()
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0) as f64;
                                bh = rest
                                    .get(1)
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0) as f64;
                                box_ = rest
                                    .get(2)
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0) as f64;
                                boy = rest
                                    .get(3)
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0) as f64;
                            }
                            EmoteFrameKind::Blank
                        } else if token == "shape" {
                            EmoteFrameKind::Shape
                        } else {
                            EmoteFrameKind::None
                        }
                    };
                    let shape_type = if path.contains("shape/circle") {
                        1
                    } else if path.contains("shape/point") {
                        0
                    } else if path.contains("shape/quad") {
                        3
                    } else {
                        2
                    };
                    updates.push(FrameInfo {
                        icon: icon.map(|(a, b)| (a as u32, b as u32)),
                        kind,
                        shape_type,
                        bw,
                        bh,
                        box_,
                        boy,
                    });
                }
            }
        }
        let mut it = updates.into_iter();
        for m in self.motions.iter_mut() {
            for n in m.nodes.iter_mut() {
                for f in n.frames.iter_mut() {
                    let Some(info) = it.next() else { return };
                    f.resolved.set(true);
                    f.resolved_icon.set(info.icon);
                    f.kind = info.kind;
                    f.shape_type = info.shape_type;
                    f.blank_w = info.bw;
                    f.blank_h = info.bh;
                    f.blank_ox = info.box_;
                    f.blank_oy = info.boy;
                }
            }
        }
    }

    fn parse_motion(&mut self, off: u32, _oname: &str, mname: &str) -> Result<(), String> {
        let psb = self.psb.clone();
        let mi = self.motions.len() - 1;
        self.motions[mi].name = mname.to_string();
        if let Some(v) = psb.object_member(off, "lastTime") {
            if let Some(d) = psb.read_double(v) {
                self.motions[mi].last_time = d;
            }
        }
        if let Some(v) = psb.object_member(off, "loopTime") {
            if let Some(d) = psb.read_double(v) {
                self.motions[mi].loop_time = d;
            }
        }
        let list_of = |key: &str| -> Option<Vec<u32>> {
            psb.object_member(off, key).and_then(|o| psb.list_items(o))
        };
        let tmp;
        if let Some(list) = list_of("layer") {
            for it in list {
                let idx = self.motions[mi].nodes.len();
                self.motions[mi].nodes.push(EmoteNode::default());
                self.motions[mi].node_list_dfs.push(idx);
                self.parse_node(mi, idx, it)?;
                self.motions[mi].layer.push(idx);
            }
        }
        if let Some(list) = list_of("parameter") {
            for it in list {
                if psb.kind_at(it) != Kind::Objects {
                    continue;
                }
                let mut v = EmoteVar::default();
                if let Some(o) = psb.object_member(it, "id") {
                    if let Some(s) = psb.read_string(o) {
                        v.id = s;
                    }
                }
                if let Some(o) = psb.object_member(it, "rangeBegin") {
                    if let Some(d) = psb.read_double(o) {
                        v.range_begin = d;
                    }
                }
                if let Some(o) = psb.object_member(it, "rangeEnd") {
                    if let Some(d) = psb.read_double(o) {
                        v.range_end = d;
                    }
                }
                if let Some(o) = psb.object_member(it, "division") {
                    if let Some(d) = psb.read_double(o) {
                        v.division = d;
                    }
                } else if let Some(o) = psb.object_member(it, "discretization") {
                    if let Some(d) = psb.read_double(o) {
                        v.division = d;
                    }
                }
                self.motions[mi].parameter.push(v);
            }
        }
        tmp = list_of("priority").unwrap_or_default();
        if !tmp.is_empty() {
            let mut pri: Vec<u32> = Vec::new();
            if psb.kind_at(tmp[0]) == Kind::Objects {
                if let Some(c) = psb.object_member(tmp[0], "content") {
                    pri = psb.list_items(c).unwrap_or_default();
                }
            } else {
                pri = tmp;
            }
            if !pri.is_empty() {
                let mut reordered: Vec<usize> = Vec::with_capacity(pri.len());
                let dfs = self.motions[mi].node_list_dfs.clone();
                for item in pri {
                    let p = psb.read_int(item).unwrap_or(-1);
                    if p < 0 || p as usize >= dfs.len() {
                        continue;
                    }
                    reordered.push(dfs[p as usize]);
                }
                if !reordered.is_empty() {
                    if reordered.len() < dfs.len() {
                        let mut seen = vec![false; dfs.len()];
                        for &idx in &reordered {
                            if idx < seen.len() {
                                seen[idx] = true;
                            }
                        }
                        for &idx in &dfs {
                            if !seen[idx] {
                                reordered.push(idx);
                            }
                        }
                    }
                    self.motions[mi].draw_order = reordered;
                }
            }
        }
        if self.motions[mi].draw_order.is_empty() {
            self.motions[mi].draw_order = self.motions[mi].node_list_dfs.clone();
        }
        if let Some(p) = psb.object_member(off, "parameterize") {
            if psb.kind_at(p) == Kind::Objects {
                let mut v = EmoteVar::default();
                if let Some(o) = psb.object_member(p, "id") {
                    if let Some(s) = psb.read_string(o) {
                        v.id = s;
                    }
                }
                if let Some(o) = psb.object_member(p, "rangeBegin") {
                    if let Some(d) = psb.read_double(o) {
                        v.range_begin = d;
                    }
                }
                if let Some(o) = psb.object_member(p, "rangeEnd") {
                    if let Some(d) = psb.read_double(o) {
                        v.range_end = d;
                    }
                }
                if let Some(o) = psb.object_member(p, "division") {
                    if let Some(d) = psb.read_double(o) {
                        v.division = d;
                    }
                } else if let Some(o) = psb.object_member(p, "discretization") {
                    if let Some(d) = psb.read_double(o) {
                        v.division = d;
                    }
                }
                if !v.id.is_empty() {
                    self.motions[mi].parameter.push(v);
                }
                self.motions[mi].is_parameterized = true;
                self.motions[mi].parameter_index = 0;
            } else if let Some(idx) = psb.read_int(p) {
                self.motions[mi].is_parameterized = true;
                self.motions[mi].parameter_index = idx as i32;
            }
        }
        if self.motions[mi].is_parameterized {
            let pidx = self.motions[mi].parameter_index;
            for n in &mut self.motions[mi].nodes {
                if !n.is_parameterized {
                    n.is_parameterized = true;
                    n.parameter_index = pidx;
                }
            }
        }
        let mut self_sync = 0.0f64;
        for n in &self.motions[mi].nodes {
            for f in &n.frames {
                if f.has_content && f.time > self_sync {
                    self_sync = f.time;
                }
            }
        }
        self.motions[mi].self_sync_time = self_sync;
        Ok(())
    }

    fn parse_node(&mut self, mi: usize, node_index: usize, off: u32) -> Result<(), String> {
        let psb = self.psb.clone();
        {
            let n = &mut self.motions[mi].nodes[node_index];
            if let Some(v) = psb.object_member(off, "label") {
                if let Some(s) = psb.read_string(v) {
                    n.label = s;
                }
            }
            let geti = |k: &str, out: &mut i32| {
                if let Some(v) = psb.object_member(off, k) {
                    if let Some(t) = psb.read_int(v) {
                        *out = t as i32;
                    }
                }
            };
            geti("type", &mut n.r#type);
            geti("meshCombine", &mut n.mesh_combine);
            geti("meshDivision", &mut n.mesh_division);
            geti("meshTransform", &mut n.mesh_transform);
            if let Some(v) = psb.object_member(off, "transformOrder") {
                if let Some(order) = psb.list_items(v) {
                    if order.len() == 4 {
                        for i in 0..4 {
                            if let Some(t) = psb.read_int(order[i]) {
                                if (0..=3).contains(&t) {
                                    n.transform_order[i] = t as i32;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(v) = psb.object_member(off, "meshSyncChildMask") {
                if let Some(t) = psb.read_int(v) {
                    n.mesh_sync_child_mask = t as u32;
                }
            }
            if let Some(v) = psb.object_member(off, "inheritMask") {
                if let Some(t) = psb.read_int(v) {
                    n.inherit_mask = t as u32;
                }
            }
            n.is_mask_node = n.r#type == 12;
            if let Some(p) = psb.object_member(off, "parameterize") {
                let k = psb.kind_at(p);
                if k != Kind::Objects && k != Kind::Null {
                    if let Some(idx) = psb.read_int(p) {
                        n.is_parameterized = true;
                        n.parameter_index = idx as i32;
                    }
                }
            }
            if let Some(v) = psb.object_member(off, "stencilType") {
                if let Some(t) = psb.read_int(v) {
                    n.stencil_type = t as i32;
                }
            }
            if let Some(v) = psb.object_member(off, "stencilCompositeMaskLayerList") {
                if let Some(labels) = psb.list_items(v) {
                    for lo in labels {
                        if let Some(s) = psb.read_string(lo) {
                            n.stencil_mask_layers.push(s);
                        }
                    }
                }
            }
        }
        let list_of = |key: &str| -> Option<Vec<u32>> {
            psb.object_member(off, key).and_then(|o| psb.list_items(o))
        };
        if let Some(list) = list_of("frameList") {
            let mut frames = Vec::with_capacity(list.len());
            for it in list {
                let mut f = EmoteFrame::default();
                self.parse_frame(it, &mut f)?;
                frames.push(f);
            }
            frames.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
            self.motions[mi].nodes[node_index].frames = frames;
        }
        if let Some(list) = list_of("children") {
            let mut kids = Vec::with_capacity(list.len());
            for it in list {
                let idx = self.motions[mi].nodes.len();
                self.motions[mi].nodes.push(EmoteNode::default());
                self.motions[mi].node_list_dfs.push(idx);
                self.parse_node(mi, idx, it)?;
                kids.push(idx);
            }
            for k in kids {
                self.motions[mi].nodes[node_index].children.push(k);
            }
        }
        Ok(())
    }

    fn parse_frame(&mut self, off: u32, out: &mut EmoteFrame) -> Result<(), String> {
        let psb = self.psb.clone();
        if psb.kind_at(off) != Kind::Objects {
            return Ok(());
        }
        if let Some(v) = psb.object_member(off, "time") {
            if let Some(d) = psb.read_double(v) {
                out.time = d;
            }
        }
        if let Some(v) = psb.object_member(off, "type") {
            if let Some(t) = psb.read_int(v) {
                out.r#type = t as i32;
            }
        }
        let Some(c) = psb.object_member(off, "content") else {
            return Ok(());
        };
        if psb.kind_at(c) == Kind::Null {
            return Ok(());
        }
        out.has_content = true;
        {
            let ft = out.time as f32;
            if ft > self.sync_time {
                self.sync_time = ft;
            }
        }
        let get = |k: &str, o: &mut f64| {
            if let Some(v) = psb.object_member(c, k) {
                if let Some(d) = psb.read_double(v) {
                    *o = d;
                }
            }
        };
        let parse_curve = |obj: u32,
                           key: &str,
                           has: &mut bool,
                           c2: &mut [f64; 2],
                           x4: &mut [f64; 4],
                           y4: &mut [f64; 4]| {
            let Some(o) = psb.object_member(obj, key) else {
                return;
            };
            if psb.kind_at(o) != Kind::Objects {
                return;
            }
            *has = true;
            if let Some(v) = psb.object_member(o, "c") {
                if let Some(l) = psb.list_items(v) {
                    if l.len() == 2 {
                        for i in 0..2 {
                            if let Some(d) = psb.read_double(l[i]) {
                                c2[i] = d;
                            }
                        }
                    }
                }
            }
            if let Some(v) = psb.object_member(o, "x") {
                if let Some(l) = psb.list_items(v) {
                    if l.len() == 4 {
                        for i in 0..4 {
                            if let Some(d) = psb.read_double(l[i]) {
                                x4[i] = d;
                            }
                        }
                    }
                }
            }
            if let Some(v) = psb.object_member(o, "y") {
                if let Some(l) = psb.list_items(v) {
                    if l.len() == 4 {
                        for i in 0..4 {
                            if let Some(d) = psb.read_double(l[i]) {
                                y4[i] = d;
                            }
                        }
                    }
                }
            }
        };
        let mut has_zcc = false;
        let mut zcc_c = [0.0; 2];
        let mut zcc_x = [0.0; 4];
        let mut zcc_y = [0.0; 4];
        let mut has_ccc = false;
        let mut ccc_c = [0.0; 2];
        let mut ccc_x = [0.0; 4];
        let mut ccc_y = [0.0; 4];
        parse_curve(c, "zcc", &mut has_zcc, &mut zcc_c, &mut zcc_x, &mut zcc_y);
        parse_curve(c, "ccc", &mut has_ccc, &mut ccc_c, &mut ccc_x, &mut ccc_y);
        out.has_zcc = has_zcc;
        out.zcc_c = zcc_c;
        out.zcc_x = zcc_x;
        out.zcc_y = zcc_y;
        out.has_ccc = has_ccc;
        out.ccc_c = ccc_c;
        out.ccc_x = ccc_x;
        out.ccc_y = ccc_y;

        let mut src_member = String::new();
        let mut icon_member = String::new();
        let has_src_member = psb.object_member(c, "src").is_some();
        if has_src_member {
            if let Some(v) = psb.object_member(c, "src") {
                if let Some(s) = psb.read_string(v) {
                    src_member = clean_name(&s);
                }
            }
        }
        if let Some(v) = psb.object_member(c, "icon") {
            if let Some(s) = psb.read_string(v) {
                icon_member = clean_name(&s);
            }
        }
        let mut has_motion = false;
        if let Some(v) = psb.object_member(c, "motion") {
            has_motion = true;
            if psb.kind_at(v) == Kind::Objects {
                if let Some(t) = psb.object_member(v, "timeOffset") {
                    if let Some(d) = psb.read_double(t) {
                        out.time_offset = d;
                    }
                }
            }
        }
        if self.spec == SpecKind::Krkr {
            out.path = if has_src_member {
                src_member.clone()
            } else {
                "layout".to_string()
            };
            let mut q = out.path.clone();
            let src_prefix = q.starts_with("src/");
            if src_prefix {
                q = q[4..].to_string();
            }
            let starts_token = |tok: &str| -> bool {
                q.starts_with(tok)
                    && (q.len() == tok.len()
                        || q.as_bytes()[tok.len()] == b'/'
                        || q.as_bytes()[tok.len()] == b':')
            };
            if q == "layout" || q == "clip" || starts_token("shape") {
                out.src = out.path.clone();
            } else if starts_token("blank") {
                out.src = "blank".into();
                out.icon = if q.len() > 6 { q[6..].to_string() } else { String::new() };
            } else if q.starts_with("motion/") {
                let rest = &q[7..];
                match rest.find('/') {
                    Some(sl) => {
                        out.sub_object = rest[..sl].to_string();
                        out.sub_motion = rest[sl + 1..].to_string();
                    }
                    None => {
                        out.sub_object = rest.to_string();
                        out.sub_motion = String::new();
                    }
                }
                out.is_sub_motion = true;
                out.src = out.sub_object.clone();
                out.icon = out.sub_motion.clone();
            } else if src_prefix {
                match q.find('/') {
                    Some(sl) => {
                        out.src = q[..sl].to_string();
                        out.icon = q[sl + 1..].to_string();
                    }
                    None => {
                        out.src = q.clone();
                        out.icon = String::new();
                    }
                }
            } else {
                out.src = q.clone();
            }
        } else if !has_src_member {
            out.path = "layout".into();
            out.src = "layout".into();
        } else {
            out.src = src_member.clone();
            out.icon = icon_member.clone();
            if has_motion {
                out.is_sub_motion = true;
                out.sub_object = src_member.clone();
                out.sub_motion = icon_member.clone();
                out.path = format!(
                    "motion/{}{}",
                    src_member,
                    if icon_member.is_empty() {
                        String::new()
                    } else {
                        format!("/{}", icon_member)
                    }
                );
            } else if src_member == "blank" {
                out.path = format!(
                    "blank{}",
                    if icon_member.is_empty() {
                        String::new()
                    } else {
                        format!("/{}", icon_member)
                    }
                );
            } else {
                out.path = format!(
                    "src/{}{}",
                    src_member,
                    if icon_member.is_empty() {
                        String::new()
                    } else {
                        format!("/{}", icon_member)
                    }
                );
            }
        }
        if out.src == "blank" {
            let mut v = [0.0f64; 4];
            let mut n = 0usize;
            let icon = out.icon.clone();
            let mut p = icon.as_str();
            let mut ok = true;
            while n < 4 && !p.is_empty() {
                // strtod-like parse
                let trimmed_start = p.trim_start();
                match trimmed_start.parse::<f64>() {
                    Ok(val) => {
                        let consumed = {
                            // find full numeric-ish prefix length
                            let mut k = 0usize;
                            let b = trimmed_start.as_bytes();
                            while k < b.len()
                                && (b[k].is_ascii_digit()
                                    || b[k] == b'.'
                                    || b[k] == b'+'
                                    || b[k] == b'-'
                                    || b[k] == b'e'
                                    || b[k] == b'E')
                            {
                                k += 1;
                            }
                            k
                        };
                        v[n] = val;
                        n += 1;
                        let rest = &trimmed_start[consumed..];
                        if let Some(r) = rest.strip_prefix(':') {
                            p = r;
                        } else if rest.is_empty() {
                            p = "";
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && n == 4 && v[0] > 0.0 && v[1] > 0.0 {
                out.has_blank_region = true;
                out.blank_w = v[0];
                out.blank_h = v[1];
                out.blank_ox = v[2];
                out.blank_oy = v[3];
            }
        }
        if let Some(v) = psb.object_member(c, "mask") {
            if let Some(t) = psb.read_int(v) {
                out.mask = t;
            }
        }
        if let Some(v) = psb.object_member(c, "coord") {
            if let Some(l) = psb.list_items(v) {
                if l.len() >= 3 {
                    if let Some(d) = psb.read_double(l[0]) {
                        out.coord_x = d;
                    }
                    if let Some(d) = psb.read_double(l[1]) {
                        out.coord_y = d;
                    }
                    if let Some(d) = psb.read_double(l[2]) {
                        out.coord_z = d;
                    }
                    out.has_coord = true;
                    let az = out.coord_z.abs() as f32;
                    if az > self.z_max {
                        self.z_max = az;
                    }
                }
            }
        }
        if let Some(v) = psb.object_member(c, "angle") {
            if let Some(d) = psb.read_double(v) {
                out.angle = d;
            }
            out.has_angle = true;
        }
        get("sx", &mut out.sx);
        get("sy", &mut out.sy);
        get("zx", &mut out.zx);
        get("zy", &mut out.zy);
        get("ox", &mut out.ox);
        get("oy", &mut out.oy);
        if let Some(v) = psb.object_member(c, "opa") {
            if let Some(d) = psb.read_double(v) {
                out.opa_raw = d;
                out.has_opa = true;
                out.opa = if self.spec != SpecKind::Krkr && d > 1.0 {
                    d / 255.0
                } else {
                    d
                };
            }
        }
        if let Some(v) = psb.object_member(c, "color") {
            if let Some(t) = psb.read_int(v) {
                out.color = t;
                out.has_color = true;
            }
        }
        if let Some(v) = psb.object_member(c, "bm") {
            if let Some(t) = psb.read_int(v) {
                out.bm = t as i32;
            }
        }
        if let Some(v) = psb.object_member(c, "mesh") {
            if psb.kind_at(v) != Kind::Null {
                if let Some(bp) = psb.object_member(v, "bp") {
                    if psb.kind_at(bp) != Kind::Null {
                        if let Some(l) = psb.list_items(bp) {
                            if l.len() == 32 {
                                let mut ok = true;
                                for i in 0..32 {
                                    match psb.read_double(l[i]) {
                                        Some(d) => out.bp[i] = d as f32,
                                        None => ok = false,
                                    }
                                }
                                out.has_bp = ok;
                            }
                        }
                    }
                }
                let mut has_cc = false;
                let mut cc_c = [0.0; 2];
                let mut cc_x = [0.0; 4];
                let mut cc_y = [0.0; 4];
                parse_curve(v, "cc", &mut has_cc, &mut cc_c, &mut cc_x, &mut cc_y);
                out.has_cc = has_cc;
                out.cc_c = cc_c;
                out.cc_x = cc_x;
                out.cc_y = cc_y;
            }
        }
        if !out.has_bp {
            for gy in 0..4 {
                for gx in 0..4 {
                    out.bp[(gy * 4 + gx) * 2] = gx as f32 / 3.0;
                    out.bp[(gy * 4 + gx) * 2 + 1] = gy as f32 / 3.0;
                }
            }
        }
        Ok(())
    }

    fn parse_timeline(&mut self, off: u32) -> Result<(), String> {
        let psb = self.psb.clone();
        let mut tl = EmoteTimeline::default();
        let geti = |k: &str, o: &mut i32| {
            if let Some(v) = psb.object_member(off, k) {
                if let Some(x) = psb.read_int(v) {
                    *o = x as i32;
                }
            }
        };
        if let Some(v) = psb.object_member(off, "label") {
            if let Some(s) = psb.read_string(v) {
                tl.label = s;
            }
        }
        geti("lastTime", &mut tl.last_time);
        geti("loopBegin", &mut tl.loop_begin);
        geti("loopEnd", &mut tl.loop_end);
        geti("diff", &mut tl.diff);
        if let Some(v) = psb.object_member(off, "variableList") {
            if let Some(items) = psb.list_items(v) {
                for it in items {
                    if psb.kind_at(it) != Kind::Objects {
                        continue;
                    }
                    let mut tv = TimeVar::default();
                    if let Some(l) = psb.object_member(it, "label") {
                        if let Some(s) = psb.read_string(l) {
                            tv.label = s;
                        }
                    }
                    if let Some(fl) = psb.object_member(it, "frameList") {
                        if let Some(frs) = psb.list_items(fl) {
                            for fo in frs {
                                if psb.kind_at(fo) != Kind::Objects {
                                    continue;
                                }
                                let mut f = TimeVarFrame::default();
                                if let Some(t) = psb.object_member(fo, "time") {
                                    if let Some(d) = psb.read_double(t) {
                                        f.time = d;
                                    }
                                }
                                if let Some(t) = psb.object_member(fo, "type") {
                                    if let Some(ti) = psb.read_int(t) {
                                        f.r#type = ti as i32;
                                    }
                                }
                                if let Some(cn) = psb.object_member(fo, "content") {
                                    if psb.kind_at(cn) != Kind::Null {
                                        f.has_content = true;
                                        if let Some(e) = psb.object_member(cn, "easing") {
                                            if let Some(d) = psb.read_double(e) {
                                                f.easing = d;
                                            }
                                        }
                                        if let Some(v2) = psb.object_member(cn, "value") {
                                            if let Some(d) = psb.read_double(v2) {
                                                f.value = d;
                                            }
                                        }
                                    }
                                }
                                tv.frames.push(f);
                            }
                            tv.frames.sort_by(|a, b| {
                                a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal)
                            });
                        }
                    }
                    tl.variables.push(tv);
                }
            }
        }
        self.timelines.push(tl);
        Ok(())
    }

    fn parse_source(&mut self, off: u32, name: &str) -> Result<(), String> {
        let psb = self.psb.clone();
        let mut src = EmoteSource {
            name: name.to_string(),
            ..Default::default()
        };
        if let Some(t) = psb.object_member(off, "type") {
            if let Some(ti) = psb.read_int(t) {
                src.r#type = ti as i32;
            }
        }
        if let Some(v) = psb.object_member(off, "texture") {
            if let Some(t) = psb.object_member(v, "type") {
                if let Some(s) = psb.read_string(t) {
                    src.texture_type = s;
                }
            }
            if let Some(w) = psb.object_member(v, "width") {
                if let Some(d) = psb.read_double(w) {
                    src.texture_width = d as i32;
                }
            }
            if let Some(h) = psb.object_member(v, "height") {
                if let Some(d) = psb.read_double(h) {
                    src.texture_height = d as i32;
                }
            }
            if let Some(p) = psb.object_member(v, "pixel") {
                if let Some((idx, extra)) = psb.read_resource(p) {
                    src.pixel_chunk = idx;
                    src.pixel_extra = extra;
                }
            }
        }
        if let Some(v) = psb.object_member(off, "icon") {
            if let Some((keys, vals)) = psb.object_entries(v) {
                for i in 0..keys.len() {
                    let mut ic = EmoteIcon {
                        name: keys[i].clone(),
                        ..Default::default()
                    };
                    let get = |k: &str, o: &mut f64| {
                        if let Some(m) = psb.object_member(vals[i], k) {
                            if let Some(d) = psb.read_double(m) {
                                *o = d;
                            }
                        }
                    };
                    get("originX", &mut ic.origin_x);
                    get("originY", &mut ic.origin_y);
                    get("width", &mut ic.width);
                    get("height", &mut ic.height);
                    get("left", &mut ic.left);
                    get("top", &mut ic.top);
                    if self.spec == SpecKind::Krkr {
                        if let Some(m) = psb.object_member(vals[i], "compress") {
                            if let Some(s) = psb.read_string(m) {
                                ic.compress = clean_name(&s);
                            }
                        } else {
                            ic.compress = "none".into();
                        }
                        if let Some(m) = psb.object_member(vals[i], "pixel") {
                            if let Some((idx, extra)) = psb.read_resource(m) {
                                ic.pixel_chunk = idx;
                                ic.pixel_extra = extra;
                            }
                        }
                        if let Some(m) = psb.object_member(vals[i], "pal") {
                            ic.has_pal = true;
                            if let Some((idx, extra)) = psb.read_resource(m) {
                                ic.pal_chunk = idx;
                                ic.pal_extra = extra;
                            }
                        }
                    }
                    if let Some(a) = psb.object_member(vals[i], "attr") {
                        if let Some(ai) = psb.read_int(a) {
                            ic.attr = ai as i32;
                        }
                    }
                    if let Some(md) = psb.object_member(vals[i], "metadata") {
                        if let Some(z) = psb.object_member(md, "zorder") {
                            if let Some(zi) = psb.read_int(z) {
                                ic.zorder = zi as i32;
                            }
                        }
                    }
                    if let Some(cl) = psb.object_member(vals[i], "clip") {
                        if psb.kind_at(cl) == Kind::Objects {
                            ic.has_clip = true;
                            let cget = |k: &str, o: &mut f64| {
                                if let Some(m) = psb.object_member(cl, k) {
                                    if let Some(d) = psb.read_double(m) {
                                        *o = d;
                                    }
                                }
                            };
                            cget("bottom", &mut ic.clip_bottom);
                            cget("left", &mut ic.clip_left);
                            cget("right", &mut ic.clip_right);
                            cget("top", &mut ic.clip_top);
                        }
                    }
                    src.icons.push(ic);
                }
            }
        }
        self.sources.push(src);
        Ok(())
    }

    fn apply_attrcomp(&mut self) {
        let removals = std::mem::take(&mut self.pending_removals);
        for (chara, motion, layer, value) in removals {
            if value > 0.0 {
                continue;
            }
            let Some(obj) = self.find_object(&chara) else { continue };
            let entries = self.objects[obj].motions.clone();
            for (mn, midx) in entries {
                if mn != motion || midx >= self.motions.len() {
                    continue;
                }
                for n in &mut self.motions[midx].nodes {
                    if n.label == layer {
                        n.removed = true;
                    }
                }
            }
        }
    }

    fn build_parameter_index(&mut self) {
        self.object_parameter_index.clear();
        self.parameter_index.clear();
        for obj in &self.objects {
            for (_, midx) in &obj.motions {
                if *midx >= self.motions.len() {
                    continue;
                }
                for p in &self.motions[*midx].parameter {
                    let list = self
                        .object_parameter_index
                        .entry(format!("{}/{}", obj.name, p.id))
                        .or_default();
                    if !list.contains(midx) {
                        list.push(*midx);
                    }
                }
            }
        }
        for mi in 0..self.motions.len() {
            for p in &self.motions[mi].parameter {
                let list = self.parameter_index.entry(p.id.clone()).or_default();
                if list.last().copied() != Some(mi) {
                    list.push(mi);
                }
            }
        }
    }

    // -------- lookups --------

    pub fn find_object(&self, name: &str) -> Option<usize> {
        self.objects.iter().position(|o| o.name == name)
    }
    pub fn find_motion(&self, object: &str, motion: &str) -> i32 {
        let Some(o) = self.find_object(object) else {
            return -1;
        };
        for (mn, idx) in &self.objects[o].motions {
            if mn == motion {
                return *idx as i32;
            }
        }
        -1
    }
    pub fn find_timeline(&self, label: &str) -> Option<usize> {
        self.timelines.iter().position(|t| t.label == label)
    }
    pub fn find_motion_by_path(&self, path: &str) -> i32 {
        if !path.starts_with("motion/") {
            return -1;
        }
        let rest = &path[7..];
        let Some(slash) = rest.find('/') else {
            return -1;
        };
        let object = &rest[..slash];
        let mrest = &rest[slash + 1..];
        let motion = match mrest.find('/') {
            Some(e) => &mrest[..e],
            None => mrest,
        };
        self.find_motion(object, motion)
    }
    pub fn find_icon_by_path(&self, path: &str) -> Option<(usize, usize)> {
        if !path.starts_with("src/") {
            return None;
        }
        let rest = &path[4..];
        let slash = rest.find('/')?;
        let src_name = &rest[..slash];
        let irest = &rest[slash + 1..];
        let icon_name = match irest.find('/') {
            Some(e) => &irest[..e],
            None => irest,
        };
        let si = self.find_source(src_name)?;
        let ii = self.sources[si].icons.iter().position(|ic| ic.name == icon_name)?;
        Some((si, ii))
    }
    pub fn find_var(&self, id: &str) -> Option<&EmoteVar> {
        for m in &self.motions {
            for p in &m.parameter {
                if p.id == id {
                    return Some(p);
                }
            }
        }
        None
    }
    pub fn find_source(&self, name: &str) -> Option<usize> {
        self.sources.iter().position(|s| s.name == name)
    }
    pub fn find_icon(&self, src: usize, icon: &str) -> Option<usize> {
        self.sources
            .get(src)?
            .icons
            .iter()
            .position(|ic| ic.name == icon)
    }

    // -------- legacy runtime variable table --------

    fn runtime_key(name: &str) -> String {
        clean_name(name)
    }
    pub fn get_variable_value(&self, name: &str, out: &mut f32) -> bool {
        let rv = self.runtime_variables.borrow();
        if let Some(v) = rv.get(clean_name_str(name)) {
            *out = *v;
            true
        } else {
            false
        }
    }
    pub fn set_variable_value(&self, name: &str, value: f64) {
        if self.is_motion_file {
            return;
        }
        let key = Self::runtime_key(name);
        for sel in &self.selectors {
            if sel.label != key {
                continue;
            }
            let opt = value as i32;
            if opt >= 0 && (opt as usize) < sel.options.len() {
                for (i, item) in sel.options.iter().enumerate() {
                    self.set_variable_value(
                        &item.label,
                        if i == opt as usize {
                            item.on_value
                        } else {
                            item.off_value
                        },
                    );
                }
            }
            return;
        }
        let mut rv = self.runtime_variables.borrow_mut();
        if let Some(v) = rv.get_mut(&key) {
            *v = value as f32;
        }
    }
    pub fn find_object_parameter_motions(&self, key: &str) -> Option<&Vec<usize>> {
        self.object_parameter_index.get(key)
    }
    pub fn find_parameter_motions(&self, param_id: &str) -> Option<&Vec<usize>> {
        self.parameter_index.get(param_id)
    }

    // -------- icon / atlas decoding --------

    pub fn ensure_atlas(&self, source_index: usize) -> Result<(), String> {
        let src = &self.sources[source_index];
        if src.rgba_decoded.get() {
            return Ok(());
        }
        if src.pixel_chunk < 0 {
            return Err("emote: source has no pixel chunk".into());
        }
        let bytes = self
            .psb
            .chunk_bytes(src.pixel_chunk as usize, src.pixel_extra)
            .ok_or_else(|| "emote: bad atlas chunk".to_string())?;
        match src.texture_type.as_str() {
            "DXT5" => {
                let rgba = decode_bc3(bytes, src.texture_width, src.texture_height)
                    .ok_or_else(|| "emote: BC3 decode failed".to_string())?;
                *src.rgba.borrow_mut() = rgba;
            }
            "BC7" => {
                if src.texture_width % 4 != 0 || src.texture_height % 4 != 0 {
                    return Err("emote: bad BC7 atlas size".into());
                }
                let rgba = bc7_decode_image(bytes, src.texture_width, src.texture_height)
                    .ok_or_else(|| "emote: BC7 decode failed".to_string())?;
                *src.rgba.borrow_mut() = rgba;
            }
            "RGBA8" => {
                let need = (src.texture_width as usize)
                    .saturating_mul(src.texture_height as usize)
                    .saturating_mul(4);
                if bytes.len() < need {
                    return Err("emote: short RGBA8 atlas".into());
                }
                let mut out = bytes[..need].to_vec();
                if self.spec != SpecKind::Common {
                    for i in (0..need).step_by(4) {
                        out.swap(i, i + 2);
                    }
                }
                *src.rgba.borrow_mut() = out;
            }
            "L8" | "A8L8" => {
                let bpp = if src.texture_type == "A8L8" { 2 } else { 1 };
                let px = (src.texture_width as usize) * (src.texture_height as usize);
                if bytes.len() < px * bpp {
                    return Err("emote: short luminance atlas".into());
                }
                let mut out = vec![0u8; px * 4];
                for i in 0..px {
                    let l = bytes[i * bpp];
                    let a = if bpp == 2 { bytes[i * 2 + 1] } else { l };
                    out[i * 4] = l;
                    out[i * 4 + 1] = l;
                    out[i * 4 + 2] = l;
                    out[i * 4 + 3] = a;
                }
                *src.rgba.borrow_mut() = out;
            }
            other => return Err(format!("emote: unsupported atlas type {}", other)),
        }
        src.rgba_decoded.set(true);
        Ok(())
    }

    pub fn read_icon_image(
        &self,
        src_index: usize,
        icon_index: usize,
        buff: &mut [u8],
        pitch: u32,
    ) -> bool {
        let src = &self.sources[src_index];
        let ic = &src.icons[icon_index];
        let pixel_chunk = if self.spec == SpecKind::Krkr {
            ic.pixel_chunk
        } else {
            src.pixel_chunk
        };
        if pixel_chunk < 0 {
            return false;
        }
        let pixel_extra = if self.spec == SpecKind::Krkr {
            ic.pixel_extra
        } else {
            src.pixel_extra
        };
        let Some(srcbuff) = self.psb.chunk_bytes(pixel_chunk as usize, pixel_extra) else {
            return false;
        };
        let buff_size = buff.len();
        let compress = ic.compress.as_str();
        if compress == "RL" {
            if ic.pal_chunk > -1 {
                let Some(palbuff) = self.psb.chunk_bytes(ic.pal_chunk as usize, ic.pal_extra)
                else {
                    return false;
                };
                let copy_pal = |dst: &mut [u8], idx: u8, pal: &[u8]| {
                    let off = idx as usize * 4;
                    if off + 4 <= pal.len() {
                        dst[..4].copy_from_slice(&pal[off..off + 4]);
                    } else {
                        dst[..4].fill(0);
                    }
                };
                let mut curr_size = 0usize;
                let mut p = 0usize;
                let mut dst = 0usize;
                while p < srcbuff.len() && curr_size < buff_size {
                    let current = srcbuff[p] as i32;
                    p += 1;
                    if current & 0x80 != 0 {
                        let count = ((current ^ 0x80) + 3) as usize;
                        if p >= srcbuff.len() {
                            break;
                        }
                        let coloridx = srcbuff[p];
                        p += 1;
                        for _ in 0..count {
                            if curr_size + 4 > buff_size {
                                break;
                            }
                            copy_pal(&mut buff[dst..dst + 4], coloridx, palbuff);
                            dst += 4;
                            curr_size += 4;
                        }
                    } else {
                        let count = (current + 1) as usize;
                        let mut count = count;
                        if curr_size + count * 4 > buff_size {
                            count = (buff_size - curr_size) / 4;
                        }
                        for i in 0..count {
                            if p + i >= srcbuff.len() {
                                break;
                            }
                            copy_pal(&mut buff[dst + i * 4..dst + i * 4 + 4], srcbuff[p + i], palbuff);
                        }
                        let avail = srcbuff.len().saturating_sub(p);
                        let actual = count.min(avail);
                        p += actual;
                        dst += actual * 4;
                        curr_size += actual * 4;
                        if actual < count {
                            break;
                        }
                    }
                }
            } else {
                let mut curr_size = 0usize;
                let mut p = 0usize;
                let mut dst = 0usize;
                while p < srcbuff.len() && curr_size < buff_size {
                    let current = srcbuff[p] as i32;
                    p += 1;
                    if current & 0x80 != 0 {
                        let count = ((current ^ 0x80) + 3) as usize;
                        if p + 4 > srcbuff.len() {
                            break;
                        }
                        let color = &srcbuff[p..p + 4];
                        p += 4;
                        for _ in 0..count {
                            if curr_size + 4 > buff_size {
                                break;
                            }
                            buff[dst..dst + 4].copy_from_slice(color);
                            dst += 4;
                            curr_size += 4;
                        }
                    } else {
                        let mut count = ((current + 1) * 4) as usize;
                        if curr_size + count > buff_size {
                            count = buff_size - curr_size;
                        }
                        if p + count > srcbuff.len() {
                            count = srcbuff.len().saturating_sub(p);
                        }
                        if count == 0 {
                            break;
                        }
                        buff[dst..dst + count].copy_from_slice(&srcbuff[p..p + count]);
                        p += count;
                        dst += count;
                        curr_size += count;
                    }
                }
            }
        } else if compress == "none" {
            if ic.pal_chunk >= 0 {
                if ic.width <= 0.0 || ic.height <= 0.0 || pitch == 0 {
                    return false;
                }
                let Some(palbuff) = self.psb.chunk_bytes(ic.pal_chunk as usize, ic.pal_extra)
                else {
                    return false;
                };
                let width = ic.width as u32;
                let pixel_count = (srcbuff.len() as u32).min(width.saturating_mul(ic.height as u32));
                for i in 0..pixel_count {
                    let destination =
                        ((i / width) as usize) * pitch as usize + ((i % width) as usize) * 4;
                    if destination + 4 > buff_size {
                        break;
                    }
                    let po = srcbuff[i as usize] as usize * 4;
                    if po + 4 <= palbuff.len() {
                        buff[destination..destination + 4]
                            .copy_from_slice(&palbuff[po..po + 4]);
                    } else {
                        buff[destination..destination + 4].fill(0);
                    }
                }
            } else {
                let cpy = (srcbuff.len() as u32).min(buff_size as u32) as usize;
                buff[..cpy].copy_from_slice(&srcbuff[..cpy]);
            }
        } else if self.spec != SpecKind::Krkr {
            let bpp = match src.texture_type.as_str() {
                "RGBA8" => 4,
                "A8L8" => 2,
                "L8" => 1,
                _ => return false,
            };
            let tex_w = src.texture_width as f64;
            let tex_h = src.texture_height as f64;
            let left = ic.left;
            let top = ic.top;
            let x0 = (left + ic.width).min(tex_w) - left;
            let y0 = (top + ic.height).min(tex_h) - top;
            if left < 0.0 || top < 0.0 || x0 < 0.0 || y0 < 0.0 || pitch == 0 {
                return false;
            }
            let start = ((top * tex_w) as usize + left as usize) * bpp;
            let cppitch = ((x0 as u32) * 4).min(pitch);
            let height = (y0 as u32).min(buff_size as u32 / pitch);
            let stride = tex_w as usize * bpp;
            let width = cppitch / 4;
            for i in 0..height {
                if start + i as usize * stride + width as usize * bpp > srcbuff.len() {
                    break;
                }
                let sp = start + i as usize * stride;
                let dp = i as usize * pitch as usize;
                if bpp == 4 {
                    buff[dp..dp + cppitch as usize]
                        .copy_from_slice(&srcbuff[sp..sp + cppitch as usize]);
                    continue;
                }
                for x in 0..width as usize {
                    let l = srcbuff[sp + x * bpp];
                    let a = if bpp == 2 { srcbuff[sp + x * 2 + 1] } else { l };
                    buff[dp + x * 4] = l;
                    buff[dp + x * 4 + 1] = l;
                    buff[dp + x * 4 + 2] = l;
                    buff[dp + x * 4 + 3] = a;
                }
            }
        } else {
            return false;
        }
        true
    }

    pub fn icon_rgba(&self, src_index: usize, icon_index: usize) -> Option<(i32, i32, Rc<Vec<u8>>)> {
        let ic = self.sources.get(src_index)?.icons.get(icon_index)?;
        let dims = (ic.width as i32, ic.height as i32);
        if let Some(cached) = self.decoded_icons.borrow().get(&(src_index, icon_index)) {
            return Some((dims.0, dims.1, cached.clone()));
        }
        let data = self.decode_icon_rgba(src_index, icon_index)?;
        let rc = Rc::new(data);
        self.decoded_icons.borrow_mut().insert((src_index, icon_index), rc.clone());
        Some((dims.0, dims.1, rc))
    }

    pub fn decode_icon_rgba(&self, src_index: usize, icon_index: usize) -> Option<Vec<u8>> {
        let ic = &self.sources[src_index].icons[icon_index];
        let w = ic.width as i32;
        let h = ic.height as i32;
        if w <= 0 || h <= 0 {
            return None;
        }
        let pitch = (w as u32) * 4;
        let size = pitch as usize * h as usize;
        let mut rgba = vec![0u8; size];
        if !self.read_icon_image(src_index, icon_index, &mut rgba, pitch) {
            return None;
        }
        if self.color_type() == 0 {
            for i in (0..rgba.len().saturating_sub(3)).step_by(4) {
                rgba.swap(i, i + 2);
            }
        }
        Some(rgba)
    }
}

// ---------------------------------------------------------------------------
// timeline / frame sampling helpers (global free functions)
// ---------------------------------------------------------------------------

pub fn emote_frame_retains_geometry(src: &str, shape_node: bool) -> bool {
    shape_node
        || src == "layout"
        || src == "clip"
        || src == "blank"
        || src.starts_with("blank/")
        || src.starts_with("src/blank/")
        || src.starts_with("shape/")
        || src.starts_with("src/shape/")
}

pub fn emote_select_frame(
    frames: &[EmoteFrame],
    tick: f64,
    shape_node: bool,
) -> (Option<usize>, Option<usize>) {
    let mut cur: Option<usize> = None;
    let mut next: Option<usize> = None;
    for (i, f) in frames.iter().enumerate() {
        if f.time > tick {
            next = Some(i);
            break;
        }
        cur = Some(i);
    }
    let Some(mut cur_i) = cur else {
        return (None, None);
    };
    if !frames[cur_i].has_content && next.is_none() {
        for i in (0..cur_i).rev() {
            if !frames[i].has_content {
                continue;
            }
            if emote_frame_retains_geometry(&frames[i].src, shape_node) {
                cur_i = i;
            }
            break;
        }
    }
    let content_next = next.filter(|&n| frames[n].has_content);
    (Some(cur_i), content_next)
}

pub fn emote_timeline_last_time(tl: &EmoteTimeline) -> i32 {
    let mut last = tl.last_time;
    if last < 0 && !(tl.loop_begin >= 0 && tl.loop_end > tl.loop_begin) {
        for v in &tl.variables {
            for f in &v.frames {
                last = last.max(f.time.ceil() as i32 - 1);
            }
        }
    }
    last
}

pub fn emote_sample_timeline(
    track: &TimeVar,
    tick: f64,
    initial: f64,
    instant: bool,
    out: &mut f64,
) -> bool {
    let fr = &track.frames;
    if fr.is_empty() {
        return false;
    }
    let mut cur: i32 = -1;
    let mut next: i32 = -1;
    let mut prev = initial;
    for (i, f) in fr.iter().enumerate() {
        if f.time > tick {
            next = i as i32;
            break;
        }
        if cur >= 0 && fr[cur as usize].has_content {
            prev = fr[cur as usize].value;
        }
        cur = i as i32;
    }
    if cur < 0 {
        return false;
    }
    let cur = cur as usize;
    if !fr[cur].has_content {
        if cur + 1 != fr.len() {
            return false;
        }
        for i in (0..=cur).rev() {
            if fr[i].has_content {
                *out = fr[i].value;
                return true;
            }
        }
        return false;
    }
    let mut v = fr[cur].value;
    if !instant && next >= 0 {
        let ni = next as usize;
        if fr[ni].time > fr[cur].time + 1.0 {
            let span = fr[ni].time - fr[cur].time - 1.0;
            let mut r = ((tick - fr[cur].time) / span).clamp(0.0, 1.0);
            let e = fr[cur].easing;
            if e != 0.0 {
                r = r.powf(if e >= 0.0 { 1.0 + e } else { 1.0 / (1.0 - e) });
            }
            v = prev + (v - prev) * r;
        }
    }
    *out = v;
    true
}

pub fn emote_sample_track_loop(track: &TimeVar, t: f64, initial: f64, out: &mut f64) -> bool {
    emote_sample_timeline(track, t, initial, false, out)
}

pub fn emote_sample_track(track: &TimeVar, t: f64, out: &mut f64) -> bool {
    if track.frames.is_empty() {
        return false;
    }
    let mut cur: i32 = -1;
    for (i, f) in track.frames.iter().enumerate() {
        if f.time <= t {
            cur = i as i32;
        } else {
            break;
        }
    }
    if cur < 0 {
        return false;
    }
    while cur >= 0 && !track.frames[cur as usize].has_content {
        cur -= 1;
    }
    if cur < 0 {
        return false;
    }
    let cur = cur as usize;
    let f = &track.frames[cur];
    let mut v = f.value;
    if cur + 1 < track.frames.len() {
        let g = &track.frames[cur + 1];
        let interp = f.r#type != 2 || g.r#type == 2;
        if g.has_content && interp && g.time > f.time {
            v = f.value + (g.value - f.value) * (t - f.time) / (g.time - f.time);
        }
    }
    *out = v;
    true
}

// PCX-style PSB decryption header heuristics used by the plugin's file
// adapter before model parsing (mirrors plugins/emoteplayer/emotefile.cpp).
pub struct RawPsbHeader {
    pub version: u16,
    pub encrypt: u16,
    pub offset_encrypt: u32,
    pub offset_names: u32,
    pub offset_strings: u32,
    pub offset_strings_data: u32,
    pub offset_chunk_offsets: u32,
    pub offset_chunk_lengths: u32,
    pub offset_chunk_data: u32,
    pub offset_entries: u32,
    pub checksum: u32,
    pub offset_extra_chunk_offsets: u32,
    pub offset_extra_chunk_lengths: u32,
    pub offset_extra_chunk_data: u32,
}

impl RawPsbHeader {
    pub fn is_encrypted(&self) -> bool {
        self.offset_encrypt > 56 + 16
            || self.offset_names == 0
            || (self.version > 1
                && self.offset_encrypt != self.offset_names
                && self.offset_encrypt != 0)
    }
    pub fn header_length(&self) -> u32 {
        if self.version < 3 {
            40
        } else if self.version > 3 {
            56
        } else {
            44
        }
    }
}

pub fn parse_raw_psb_header(b: &[u8]) -> Option<RawPsbHeader> {
    if b.len() < 16 {
        return None;
    }
    let rd16 = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let mut h = RawPsbHeader {
        version: rd16(4),
        encrypt: rd16(6),
        offset_encrypt: rd32(8),
        offset_names: rd32(12),
        offset_strings: 0,
        offset_strings_data: 0,
        offset_chunk_offsets: 0,
        offset_chunk_lengths: 0,
        offset_chunk_data: 0,
        offset_entries: 0,
        checksum: 0,
        offset_extra_chunk_offsets: 0,
        offset_extra_chunk_lengths: 0,
        offset_extra_chunk_data: 0,
    };
    if (h.offset_names as usize) < b.len() {
        if b.len() < 40 {
            return None;
        }
        h.offset_strings = rd32(16);
        h.offset_strings_data = rd32(20);
        h.offset_chunk_offsets = rd32(24);
        h.offset_chunk_lengths = rd32(28);
        h.offset_chunk_data = rd32(32);
        h.offset_entries = rd32(36);
        if h.version > 2 {
            if b.len() < 44 {
                return None;
            }
            h.checksum = rd32(40);
        }
        if h.version > 3 {
            if b.len() < 56 {
                return None;
            }
            h.offset_extra_chunk_offsets = rd32(44);
            h.offset_extra_chunk_lengths = rd32(48);
            h.offset_extra_chunk_data = rd32(52);
        }
    }
    Some(h)
}

/// Apply the plugin's explicit seed decryption to a raw PSB buffer.
/// Mirrors `emotefile::load` in the krkr emoteplayer plugin.
pub fn decrypt_psb_with_seed(raw: &mut [u8], seed: u32) {
    let Some(hdr) = parse_raw_psb_header(raw) else {
        return;
    };
    if seed == 0 {
        return;
    }
    let mut cipher = PsbCipher::default();
    cipher.init(seed);
    let h = hdr;
    if h.is_encrypted() && h.header_length() > raw.len() as u32 {
        cipher.xor_bytes(&mut h.offset_encrypt.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_names.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_strings.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_strings_data.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_chunk_offsets.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_chunk_lengths.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_chunk_data.to_le_bytes());
        cipher.xor_bytes(&mut h.offset_entries.to_le_bytes());
        if h.version > 2 {
            cipher.xor_bytes(&mut h.checksum.to_le_bytes());
        }
        if h.version > 3 {
            cipher.xor_bytes(&mut h.offset_extra_chunk_offsets.to_le_bytes());
            cipher.xor_bytes(&mut h.offset_extra_chunk_lengths.to_le_bytes());
            cipher.xor_bytes(&mut h.offset_extra_chunk_data.to_le_bytes());
        }
        let put32 = |raw: &mut [u8], off: usize, v: u32| {
            if off + 4 <= raw.len() {
                raw[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
        };
        put32(raw, 8, h.offset_encrypt);
        put32(raw, 12, h.offset_names);
        put32(raw, 16, h.offset_strings);
        put32(raw, 20, h.offset_strings_data);
        put32(raw, 24, h.offset_chunk_offsets);
        put32(raw, 28, h.offset_chunk_lengths);
        put32(raw, 32, h.offset_chunk_data);
        put32(raw, 36, h.offset_entries);
        if h.version > 2 {
            put32(raw, 40, h.checksum);
        }
        if h.version > 3 {
            put32(raw, 44, h.offset_extra_chunk_offsets);
            put32(raw, 48, h.offset_extra_chunk_lengths);
            put32(raw, 52, h.offset_extra_chunk_data);
        }
    }
    if h.version == 2 {
        let begin = h.offset_encrypt as usize;
        let end = h.offset_chunk_offsets as usize;
        if begin <= end && end <= raw.len() {
            cipher.xor_bytes(&mut raw[begin..end]);
        }
    }
}
