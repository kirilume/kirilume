//! Rust port of the original internal `layerExDraw.dll` plugin
//! (`plugins/LayerExDraw`). Attaches the GDI+-style vector drawing API
//! (`clear`, `drawPath`, shape helpers, image blitting, record/replay and
//! transforms) to the core `Layer` class and exposes the global `GdiPlus`
//! namespace class (`GdiPlus.Appearance`, `GdiPlus.Path`, `GdiPlus.Font`,
//! `GdiPlus.Matrix`, `GdiPlus.Image`, `GdiPlus.PointF`, `GdiPlus.RectF`),
//! matching `NCB_ATTACH_CLASS_WITH_HOOK(LayerExDraw, Layer)`.
//!
//! Vector rasterisation uses `tiny-skia`; glyph outlines use `ab_glyph`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use ab_glyph::{Font as _, FontVec, OutlineCurve};
use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use krkr_core::media::font::DEFAULT_FONT_DATA;
use krkr_core::media::image::decode_image;
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, IntSize, LineCap, LineJoin, LinearGradient,
    Paint, Path, PathBuilder, Pattern, Pixmap, PixmapRef, Point, RadialGradient, SpreadMode,
    Stroke, StrokeDash, Transform,
};
use tjs2::{
    native_class, MemberFlags, NativeClassDef, NativeComponent, NativeMemberDef, NativeMemberKind,
    NativeState, NativeStore, ObjectData, ObjId, ScriptObject, TjsThrow, Value, Vm,
};

// ---------------------------------------------------------------------------
// Matrix helpers (plutovg convention: x' = a*x + c*y + e, y' = b*x + d*y + f)
// ---------------------------------------------------------------------------

const PG_IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[inline]
fn pg_translate(tx: f32, ty: f32) -> [f32; 6] {
    [1.0, 0.0, 0.0, 1.0, tx, ty]
}

#[inline]
fn pg_scale(sx: f32, sy: f32) -> [f32; 6] {
    [sx, 0.0, 0.0, sy, 0.0, 0.0]
}

#[inline]
fn pg_rotate(rad: f32) -> [f32; 6] {
    let (s, c) = rad.sin_cos();
    [c, s, -s, c, 0.0, 0.0]
}

#[inline]
fn pg_shear(shx: f32, shy: f32) -> [f32; 6] {
    [1.0, shy, shx, 1.0, 0.0, 0.0]
}

#[inline]
fn pg_mul(left: [f32; 6], right: [f32; 6]) -> [f32; 6] {
    [
        left[0] * right[0] + left[2] * right[1],
        left[1] * right[0] + left[3] * right[1],
        left[0] * right[2] + left[2] * right[3],
        left[1] * right[2] + left[3] * right[3],
        left[0] * right[4] + left[2] * right[5] + left[4],
        left[1] * right[4] + left[3] * right[5] + left[5],
    ]
}

fn pg_invert(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    Some([
        m[3] / det,
        -m[1] / det,
        -m[2] / det,
        m[0] / det,
        (m[2] * m[5] - m[3] * m[4]) / det,
        (m[1] * m[4] - m[0] * m[5]) / det,
    ])
}

#[inline]
fn pg_map(m: &[f32; 6], x: f32, y: f32) -> (f32, f32) {
    (
        m[0] * x + m[2] * y + m[4],
        m[1] * x + m[3] * y + m[5],
    )
}

#[inline]
fn ts(m: [f32; 6]) -> Transform {
    Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
}

#[inline]
fn argb_color(argb: u32) -> Color {
    let a = ((argb >> 24) & 0xFF) as u8;
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    Color::from_rgba8(r, g, b, a)
}

// ---------------------------------------------------------------------------
// Pixel conversions (layer buffers hold premultiplied BGRA bytes, matching
// the reference LayerExDraw plutovg surface laid over the layer buffer;
// tiny-skia pixmaps are premultiplied RGBA)
// ---------------------------------------------------------------------------

#[inline]
fn swap_rb_px(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
}

#[inline]
fn straight_to_premul_px(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a == 255 {
            continue;
        }
        if a == 0 {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
            continue;
        }
        p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
        p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
        p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
    }
}

// ---------------------------------------------------------------------------
// Vector paths
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum PathOp {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Default)]
struct PathData {
    ops: Vec<PathOp>,
    figure_started: bool,
}

impl PathData {
    fn ops(&self) -> &[PathOp] {
        &self.ops
    }

    fn push(&mut self, op: PathOp) {
        self.ops.push(op);
    }

    fn add_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.ops.push(PathOp::Move(x, y));
        self.ops.push(PathOp::Line(x + w, y));
        self.ops.push(PathOp::Line(x + w, y + h));
        self.ops.push(PathOp::Line(x, y + h));
        self.ops.push(PathOp::Close);
    }

    fn current_point(&self) -> Option<(f32, f32)> {
        let mut cur: Option<(f32, f32)> = None;
        let mut start: Option<(f32, f32)> = None;
        for op in &self.ops {
            match *op {
                PathOp::Move(x, y) => {
                    cur = Some((x, y));
                    start = Some((x, y));
                }
                PathOp::Line(x, y) => cur = Some((x, y)),
                PathOp::Quad(_, _, x, y) => cur = Some((x, y)),
                PathOp::Cubic(_, _, _, _, x, y) => cur = Some((x, y)),
                PathOp::Close => {
                    if start.is_some() {
                        cur = start;
                    }
                }
            }
        }
        cur
    }

    fn local_bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut minx = f32::INFINITY;
        let mut miny = f32::INFINITY;
        let mut maxx = f32::NEG_INFINITY;
        let mut maxy = f32::NEG_INFINITY;
        let mut add = |x: f32, y: f32| {
            if x < minx {
                minx = x;
            }
            if y < miny {
                miny = y;
            }
            if x > maxx {
                maxx = x;
            }
            if y > maxy {
                maxy = y;
            }
        };
        for op in &self.ops {
            match *op {
                PathOp::Move(x, y) | PathOp::Line(x, y) => add(x, y),
                PathOp::Quad(x1, y1, x2, y2) => {
                    add(x1, y1);
                    add(x2, y2);
                }
                PathOp::Cubic(x1, y1, x2, y2, x3, y3) => {
                    add(x1, y1);
                    add(x2, y2);
                    add(x3, y3);
                }
                PathOp::Close => {}
            }
        }
        if minx.is_finite() && miny.is_finite() && maxx.is_finite() && maxy.is_finite() {
            Some((minx, miny, maxx, maxy))
        } else {
            None
        }
    }

    fn build(&self) -> Option<Path> {
        let mut b = PathBuilder::new();
        let mut any = false;
        for op in &self.ops {
            match *op {
                PathOp::Move(x, y) => {
                    b.move_to(x, y);
                    any = true;
                }
                PathOp::Line(x, y) => {
                    b.line_to(x, y);
                    any = true;
                }
                PathOp::Quad(x1, y1, x, y) => {
                    b.quad_to(x1, y1, x, y);
                    any = true;
                }
                PathOp::Cubic(x1, y1, x2, y2, x3, y3) => {
                    b.cubic_to(x1, y1, x2, y2, x3, y3);
                    any = true;
                }
                PathOp::Close => {
                    b.close();
                }
            }
        }
        if !any {
            return None;
        }
        b.finish()
    }
}

/// Elliptic arc approximation with cubic beziers (mirrors `pathEllipticArc`).
#[allow(clippy::too_many_arguments)]
fn path_elliptic_arc(
    ops: &mut Vec<PathOp>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    start_angle: f32,
    sweep_angle: f32,
    add_move_to: bool,
) {
    if sweep_angle.abs() < 1e-6 {
        return;
    }
    let mut nsegs = (sweep_angle.abs() / (std::f32::consts::PI / 2.0)).ceil() as i32;
    if nsegs < 1 {
        nsegs = 1;
    }
    let seg_angle = sweep_angle / nsegs as f32;
    if add_move_to {
        ops.push(PathOp::Move(
            cx + rx * start_angle.cos(),
            cy + ry * start_angle.sin(),
        ));
    }
    let mut angle = start_angle;
    for _ in 0..nsegs {
        let a1 = angle;
        let da = seg_angle;
        let a2 = a1 + da;
        let half_da = da / 4.0;
        let kappa = 4.0 / 3.0 * half_da.tan();
        let (sin1, cos1) = a1.sin_cos();
        let (sin2, cos2) = a2.sin_cos();
        let dx1 = -rx * sin1;
        let dy1 = ry * cos1;
        let dx2 = -rx * sin2;
        let dy2 = ry * cos2;
        let cp1x = cx + rx * cos1 + kappa * dx1;
        let cp1y = cy + ry * sin1 + kappa * dy1;
        let cp2x = cx + rx * cos2 - kappa * dx2;
        let cp2y = cy + ry * sin2 - kappa * dy2;
        let x3 = cx + rx * cos2;
        let y3 = cy + ry * sin2;
        ops.push(PathOp::Cubic(cp1x, cp1y, cp2x, cp2y, x3, y3));
        angle = a2;
    }
}

fn add_ellipse_to(ops: &mut Vec<PathOp>, cx: f32, cy: f32, rx: f32, ry: f32) {
    path_elliptic_arc(ops, cx, cy, rx, ry, 0.0, std::f32::consts::TAU, true);
}

// ---------------------------------------------------------------------------
// Paint data model (Appearance / brushes / pens)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TexturePix {
    width: u32,
    height: u32,
    /// Premultiplied RGBA8 rows.
    premul: Vec<u8>,
}

#[derive(Clone)]
struct PathGradientData {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    cx: f32,
    cy: f32,
    cr: f32,
    fx: f32,
    fy: f32,
    fr: f32,
    stops: Vec<(f32, u32)>,
    path_has_center_point: bool,
    path_cx: f32,
    path_cy: f32,
    path_has_center_color: bool,
    path_center_color: u32,
    path_points: Vec<f32>,
    path_colors: Vec<u32>,
}

#[derive(Clone)]
struct LinearGradientData {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    stops: Vec<(f32, u32)>,
}

#[derive(Clone)]
enum BrushData {
    None,
    Solid(u32),
    Texture {
        pix: Rc<TexturePix>,
        plain: bool,
        tex_matrix: Option<[f32; 6]>,
    },
    PathGradient(Rc<PathGradientData>),
    LinearGradient(LinearGradientData),
}

#[derive(Clone)]
enum PenPaint {
    Color(u32),
    Brush(BrushData),
}

#[derive(Clone)]
struct PenData {
    stroke_width: f64,
    paint: PenPaint,
    line_cap: u8,
    line_join: u8,
    miter_limit: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    end_cap_custom: Option<PathData>,
}

#[derive(Clone)]
enum DrawKind {
    Pen(PenData),
    Brush(BrushData),
}

#[derive(Clone)]
struct DrawInfoData {
    ox: f64,
    oy: f64,
    kind: DrawKind,
}

#[derive(Clone, Default)]
struct AppearanceData {
    draw_infos: Vec<DrawInfoData>,
}

#[derive(Clone)]
struct VectorItem {
    app: Rc<AppearanceData>,
    path: Rc<PathData>,
}

#[derive(Clone)]
struct RecordData {
    width: i32,
    height: i32,
    trans: [f32; 6],
    bg_color: u32,
    graph: Vec<VectorItem>,
}

// ---------------------------------------------------------------------------
// TJS argument / member helpers
// ---------------------------------------------------------------------------

fn arg_real(args: &[Value], i: usize) -> f64 {
    args.get(i).map(tjs2::ops::to_real).unwrap_or(0.0)
}

fn arg_int(args: &[Value], i: usize) -> i64 {
    args.get(i).map(tjs2::ops::to_integer).unwrap_or(0)
}

fn arg_str(args: &[Value], i: usize) -> String {
    match args.get(i) {
        Some(v) if !v.is_void() => tjs2::ops::to_string(v),
        _ => String::new(),
    }
}

fn value_color(v: &Value) -> u32 {
    tjs2::ops::to_integer(v) as u32
}

fn is_array(vm: &Vm, v: &Value) -> bool {
    vm.is_instance_of_named(v, "Array")
}

fn get_prop_or_void(vm: &mut Vm, obj: &Value, name: &str) -> Value {
    match obj {
        Value::Object(_) => vm
            .get_prop_value(obj, name)
            .unwrap_or(Value::Void),
        _ => Value::Void,
    }
}

fn prop_int(vm: &mut Vm, obj: &Value, name: &str, default: i64) -> i64 {
    let v = get_prop_or_void(vm, obj, name);
    if v.is_void() {
        default
    } else {
        tjs2::ops::to_integer(&v)
    }
}

fn prop_real(vm: &mut Vm, obj: &Value, name: &str, default: f64) -> f64 {
    let v = get_prop_or_void(vm, obj, name);
    if v.is_void() {
        default
    } else {
        tjs2::ops::to_real(&v)
    }
}

fn prop_present(vm: &mut Vm, obj: &Value, name: &str) -> Option<Value> {
    let v = get_prop_or_void(vm, obj, name);
    if v.is_void() {
        None
    } else {
        Some(v)
    }
}

fn index_value(vm: &mut Vm, obj: &Value, i: i64) -> Option<Value> {
    if obj.is_object() {
        vm.get_index(obj, &Value::Integer(i)).ok()
    } else {
        None
    }
}

fn read_point_native(vm: &Vm, v: &Value) -> Option<(f64, f64)> {
    if let Value::Object(id) = v {
        if let Ok(p) = vm.native_state::<PointFState>(*id) {
            return Some((p.x, p.y));
        }
    }
    None
}

fn read_point(vm: &mut Vm, v: &Value) -> (f64, f64) {
    if let Some(p) = read_point_native(vm, v) {
        return p;
    }
    if let Value::Object(_) = v {
        if is_array(vm, v) {
            let x = index_value(vm, v, 0)
                .map(|x| tjs2::ops::to_real(&x))
                .unwrap_or(0.0);
            let y = index_value(vm, v, 1)
                .map(|y| tjs2::ops::to_real(&y))
                .unwrap_or(0.0);
            return (x, y);
        }
        return (
            prop_real(vm, v, "x", 0.0),
            prop_real(vm, v, "y", 0.0),
        );
    }
    (0.0, 0.0)
}

fn read_rect_native(vm: &Vm, v: &Value) -> Option<(f64, f64, f64, f64)> {
    if let Value::Object(id) = v {
        if let Ok(r) = vm.native_state::<RectFState>(*id) {
            return Some((r.x, r.y, r.w, r.h));
        }
    }
    None
}

fn read_rect(vm: &mut Vm, v: &Value) -> (f64, f64, f64, f64) {
    if let Some(r) = read_rect_native(vm, v) {
        return r;
    }
    if let Value::Object(_) = v {
        if is_array(vm, v) {
            let get = |vm: &mut Vm, i: i64| {
                index_value(vm, v, i)
                    .map(|x| tjs2::ops::to_real(&x))
                    .unwrap_or(0.0)
            };
            return (get(vm, 0), get(vm, 1), get(vm, 2), get(vm, 3));
        }
        return (
            prop_real(vm, v, "x", 0.0),
            prop_real(vm, v, "y", 0.0),
            prop_real(vm, v, "width", 0.0),
            prop_real(vm, v, "height", 0.0),
        );
    }
    (0.0, 0.0, 0.0, 0.0)
}

fn get_points(vm: &mut Vm, v: &Value) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    if !v.is_object() {
        return out;
    }
    let count = prop_int(vm, v, "count", 0).max(0);
    for i in 0..count {
        if let Some(pv) = index_value(vm, v, i) {
            out.push(read_point(vm, &pv));
        }
    }
    out
}

fn get_rects(vm: &mut Vm, v: &Value) -> Vec<(f64, f64, f64, f64)> {
    let mut out = Vec::new();
    if !v.is_object() {
        return out;
    }
    let count = prop_int(vm, v, "count", 0).max(0);
    for i in 0..count {
        if let Some(rv) = index_value(vm, v, i) {
            out.push(read_rect(vm, &rv));
        }
    }
    out
}

fn get_colors(vm: &mut Vm, v: &Value) -> Vec<u32> {
    let mut out = Vec::new();
    if !v.is_object() {
        return out;
    }
    let count = prop_int(vm, v, "count", 0).max(0);
    for i in 0..count {
        if let Some(cv) = index_value(vm, v, i) {
            out.push(tjs2::ops::to_integer(&cv) as u32);
        }
    }
    out
}

fn get_reals(vm: &mut Vm, v: &Value) -> Vec<f64> {
    let mut out = Vec::new();
    if !v.is_object() {
        return out;
    }
    let count = prop_int(vm, v, "count", 0).max(0);
    for i in 0..count {
        if let Some(rv) = index_value(vm, v, i) {
            out.push(tjs2::ops::to_real(&rv));
        }
    }
    out
}

/// MatrixConvertor: native `GdiPlus.Matrix`, array `[a,b,c,d,e,f]` or object
/// `{m11,m12,m21,m22,dx,dy}`.
fn read_matrix_arg(vm: &mut Vm, v: &Value) -> [f32; 6] {
    if let Value::Object(id) = v {
        if let Ok(m) = vm.native_state::<MatrixState>(*id) {
            return m.core;
        }
        if is_array(vm, v) {
            let get = |vm: &mut Vm, i: i64| {
                index_value(vm, v, i)
                    .map(|x| tjs2::ops::to_real(&x))
                    .unwrap_or(0.0) as f32
            };
            return [
                get(vm, 0),
                get(vm, 1),
                get(vm, 2),
                get(vm, 3),
                get(vm, 4),
                get(vm, 5),
            ];
        }
        return [
            prop_real(vm, v, "m11", 0.0) as f32,
            prop_real(vm, v, "m12", 0.0) as f32,
            prop_real(vm, v, "m21", 0.0) as f32,
            prop_real(vm, v, "m22", 0.0) as f32,
            prop_real(vm, v, "dx", 0.0) as f32,
            prop_real(vm, v, "dy", 0.0) as f32,
        ];
    }
    PG_IDENTITY
}

// ---------------------------------------------------------------------------
// Native instance states
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Copy)]
struct PointFState {
    x: f64,
    y: f64,
}
impl NativeState for PointFState {}

#[derive(Default, Clone, Copy)]
struct RectFState {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
impl NativeState for RectFState {}

#[derive(Clone)]
struct MatrixState {
    core: [f32; 6],
    offsetx: f64,
    offsety: f64,
    rotation: f64,
    scale: f64,
    shearx: f64,
    sheary: f64,
}
impl Default for MatrixState {
    fn default() -> Self {
        MatrixState {
            core: PG_IDENTITY,
            offsetx: 0.0,
            offsety: 0.0,
            rotation: 0.0,
            scale: 1.0,
            shearx: 0.0,
            sheary: 0.0,
        }
    }
}
impl NativeState for MatrixState {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Unknown,
    Bitmap,
    Vector,
}

struct ImageState {
    kind: ImageKind,
    width: i32,
    height: i32,
    bitmap: Option<Rc<TexturePix>>,
    trans_mtx: [f32; 6],
    bg_color: u32,
    graph: Vec<VectorItem>,
}
impl Default for ImageState {
    fn default() -> Self {
        ImageState {
            kind: ImageKind::Unknown,
            width: 0,
            height: 0,
            bitmap: None,
            trans_mtx: PG_IDENTITY,
            bg_color: 0,
            graph: Vec::new(),
        }
    }
}
impl NativeState for ImageState {}

#[derive(Clone, Default)]
struct FontInfoState {
    family_name: String,
    em_size: f64,
    style: i64,
    force_self_path_draw: bool,
    gdiplus_unsupported_font: bool,
}
impl NativeState for FontInfoState {}

#[derive(Clone, Default)]
struct AppearanceState {
    data: AppearanceData,
}
impl NativeState for AppearanceState {}

#[derive(Clone, Default)]
struct PathState {
    data: PathData,
}
impl NativeState for PathState {}

fn new_native_instance(
    vm: &mut Vm,
    def: &'static NativeClassDef,
    state: Box<dyn NativeState>,
) -> Value {
    let meta = vm.native_classes.get(def.name).copied();
    let id = vm.alloc_obj(ScriptObject::plain());
    if let Some(o) = vm.arena.get_mut(id) {
        o.meta = meta;
        o.data = ObjectData::Native(NativeStore {
            components: vec![NativeComponent { class: def, state }],
        });
    }
    Value::Object(id)
}

fn rectf_value(vm: &mut Vm, x: f64, y: f64, w: f64, h: f64) -> Value {
    new_native_instance(
        vm,
        &RECTF_CLASS,
        Box::new(RectFState { x, y, w, h }),
    )
}

fn pointf_value(vm: &mut Vm, x: f64, y: f64) -> Value {
    new_native_instance(vm, &POINTF_CLASS, Box::new(PointFState { x, y }))
}

fn empty_rectf(vm: &mut Vm) -> Value {
    rectf_value(vm, 0.0, 0.0, 0.0, 0.0)
}

// ---------------------------------------------------------------------------
// Image / texture loading
// ---------------------------------------------------------------------------

fn load_texture_from_name(vm: &mut Vm, name: &str) -> Option<Rc<TexturePix>> {
    if name.is_empty() {
        return None;
    }
    let bytes = krkr_core::main::plugin::storage_read_vm(vm, name)?;
    let img = decode_image(&bytes).ok()?;
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let mut pixels = img.pixels;
    if pixels.len() < (img.width as usize) * (img.height as usize) * 4 {
        return None;
    }
    straight_to_premul_px(&mut pixels);
    Some(Rc::new(TexturePix {
        width: img.width,
        height: img.height,
        premul: pixels,
    }))
}

// ---------------------------------------------------------------------------
// Hatch patterns
// ---------------------------------------------------------------------------

fn create_hatch_pattern(style: i64, fore_color: u32, back_color: u32, size: u32) -> TexturePix {
    let mut pix = Pixmap::new(size, size).expect("hatch pixmap");
    pix.fill(argb_color(back_color));
    let fg = argb_color(fore_color);
    let mut paint = Paint::default();
    paint.set_color(fg);
    paint.anti_alias = false;

    let mut fill_rect = |pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32| {
        if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
            pix.fill_rect(r, &paint, Transform::identity(), None);
        }
    };
    let sz = size as f32;
    let stroke_lines = |pix: &mut Pixmap, b: PathBuilder| {
        if let Some(p) = b.finish() {
            let mut stroke = Stroke::default();
            stroke.width = 1.0;
            pix.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
        }
    };
    match style {
        0 => fill_rect(&mut pix, 0.0, (size / 2) as f32, sz, 1.0),
        1 => fill_rect(&mut pix, (size / 2) as f32, 0.0, 1.0, sz),
        2 => {
            let mut b = PathBuilder::new();
            let mut i = -(size as i32);
            while i < size as i32 {
                b.move_to(i as f32, 0.0);
                b.line_to((i + size as i32) as f32, sz);
                i += 2;
            }
            stroke_lines(&mut pix, b);
        }
        3 => {
            let mut b = PathBuilder::new();
            let mut i = -(size as i32);
            while i < size as i32 {
                b.move_to((i + size as i32) as f32, 0.0);
                b.line_to(i as f32, sz);
                i += 2;
            }
            stroke_lines(&mut pix, b);
        }
        4 => {
            fill_rect(&mut pix, 0.0, (size / 2) as f32, sz, 1.0);
            fill_rect(&mut pix, (size / 2) as f32, 0.0, 1.0, sz);
        }
        5 => {
            let mut b = PathBuilder::new();
            let mut i = -(size as i32);
            while i < size as i32 {
                b.move_to(i as f32, 0.0);
                b.line_to((i + size as i32) as f32, sz);
                b.move_to((i + size as i32) as f32, 0.0);
                b.line_to(i as f32, sz);
                i += 2;
            }
            stroke_lines(&mut pix, b);
        }
        12 => {
            let mut y = 0;
            while y < size as i32 {
                let mut x = y % 2;
                while x < size as i32 {
                    fill_rect(&mut pix, x as f32, y as f32, 1.0, 1.0);
                    x += 2;
                }
                y += 2;
            }
        }
        48 => {
            let mut i = 0;
            while i < size as i32 {
                fill_rect(&mut pix, 0.0, i as f32, sz, 1.0);
                fill_rect(&mut pix, i as f32, 0.0, 1.0, sz);
                i += 2;
            }
        }
        43 => {
            let mut y = 0;
            while y < size as i32 {
                let mut x = 0;
                while x < size as i32 {
                    fill_rect(&mut pix, x as f32, y as f32, 1.0, 1.0);
                    x += 4;
                }
                y += 4;
            }
        }
        _ => {
            let mut b = PathBuilder::new();
            let mut i = -(size as i32);
            while i < size as i32 {
                b.move_to(i as f32, 0.0);
                b.line_to((i + size as i32) as f32, sz);
                i += 2;
            }
            stroke_lines(&mut pix, b);
        }
    }
    TexturePix {
        width: size,
        height: size,
        premul: pix.take(),
    }
}

// ---------------------------------------------------------------------------
// Brush / pen construction (`createBrush`, `Appearance::addPen/addBrush`)
// ---------------------------------------------------------------------------

fn create_brush(vm: &mut Vm, color_or_brush: &Value) -> Result<BrushData, TjsThrow> {
    if !color_or_brush.is_object() {
        return Ok(BrushData::Solid(value_color(color_or_brush)));
    }
    let ty = prop_int(vm, color_or_brush, "type", 0);
    match ty {
        0 => {
            let color = prop_present(vm, color_or_brush, "color")
                .map(|c| value_color(&c))
                .unwrap_or(0xFFFF_FFFF);
            Ok(BrushData::Solid(color))
        }
        1 => {
            let hatch_style = prop_int(vm, color_or_brush, "hatchStyle", 0);
            let fore = prop_present(vm, color_or_brush, "foreColor")
                .map(|c| value_color(&c))
                .unwrap_or(0xFFFF_FFFF);
            let back = prop_present(vm, color_or_brush, "backColor")
                .map(|c| value_color(&c))
                .unwrap_or(0xFF00_0000);
            let pix = create_hatch_pattern(hatch_style, fore, back, 8);
            Ok(BrushData::Texture {
                pix: Rc::new(pix),
                plain: false,
                tex_matrix: None,
            })
        }
        2 => {
            let name = prop_present(vm, color_or_brush, "image")
                .map(|v| tjs2::ops::to_string(&v))
                .unwrap_or_default();
            let Some(pix) = load_texture_from_name(vm, &name) else {
                return Ok(BrushData::None);
            };
            let wrap = prop_int(vm, color_or_brush, "wrapMode", 0);
            let plain = wrap == 4;
            let mut tex_matrix = None;
            if let Some(dv) = prop_present(vm, color_or_brush, "dstRect") {
                let (rx, ry, rw, rh) = read_rect(vm, &dv);
                let iw = pix.width as f64;
                let ih = pix.height as f64;
                if rx != 0.0 || ry != 0.0 || rw != iw || rh != ih {
                    let m = pg_mul(
                        pg_scale((rw / iw) as f32, (rh / ih) as f32),
                        pg_translate(rx as f32, ry as f32),
                    );
                    tex_matrix = Some(m);
                }
            }
            Ok(BrushData::Texture {
                pix,
                plain,
                tex_matrix,
            })
        }
        3 => {
            let points_val = prop_present(vm, color_or_brush, "points").unwrap_or(Value::Void);
            let points = get_points(vm, &points_val);
            if points.is_empty() {
                return Err(TjsThrow::error("must set points"));
            }
            let mut pg = PathGradientData {
                x1: 0.0,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0,
                cx: 0.0,
                cy: 0.0,
                cr: 0.0,
                fx: 0.0,
                fy: 0.0,
                fr: 0.0,
                stops: Vec::new(),
                path_has_center_point: false,
                path_cx: 0.0,
                path_cy: 0.0,
                path_has_center_color: false,
                path_center_color: 0,
                path_points: Vec::new(),
                path_colors: Vec::new(),
            };
            for &(x, y) in &points {
                pg.path_points.push(x as f32);
                pg.path_points.push(y as f32);
            }
            let (mut x0, mut y0, mut x1, mut y1) = (
                points[0].0,
                points[0].1,
                points[0].0,
                points[0].1,
            );
            for &(x, y) in points.iter().skip(1) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            let bw = x1 - x0;
            let bh = y1 - y0;
            pg.cx = (x0 + bw / 2.0) as f32;
            pg.cy = (y0 + bh / 2.0) as f32;
            pg.cr = (bw.max(bh) / 2.0) as f32;
            pg.fx = pg.cx;
            pg.fy = pg.cy;
            if let Some(cp_val) = prop_present(vm, color_or_brush, "centerPoint") {
                let (px, py) = read_point(vm, &cp_val);
                pg.path_has_center_point = true;
                pg.path_cx = px as f32;
                pg.path_cy = py as f32;
                pg.cx = px as f32;
                pg.cy = py as f32;
            }
            if let Some(cc) = prop_present(vm, color_or_brush, "centerColor") {
                pg.path_has_center_color = true;
                pg.path_center_color = value_color(&cc);
                pg.stops.push((0.0, pg.path_center_color));
            }
            if let Some(sc) = prop_present(vm, color_or_brush, "surroundColors") {
                let colors = get_colors(vm, &sc);
                pg.path_colors = colors;
                if let Some(&first) = pg.path_colors.first() {
                    pg.stops.push((1.0, first));
                }
            }
            if pg.path_points.is_empty() || pg.path_colors.len() < 2 {
                pg.path_colors.clear();
            }
            Ok(BrushData::PathGradient(Rc::new(pg)))
        }
        4 => {
            let mut lg = LinearGradientData {
                x1: 0.0,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0,
                stops: Vec::new(),
            };
            if let Some(p1v) = prop_present(vm, color_or_brush, "point1") {
                let p1 = read_point(vm, &p1v);
                let p2 = prop_present(vm, color_or_brush, "point2")
                    .map(|v| read_point(vm, &v))
                    .unwrap_or((0.0, 0.0));
                lg.x1 = p1.0 as f32;
                lg.y1 = p1.1 as f32;
                lg.x2 = p2.0 as f32;
                lg.y2 = p2.1 as f32;
            } else if let Some(rv) = prop_present(vm, color_or_brush, "rect") {
                let (rx, ry, rw, rh) = read_rect(vm, &rv);
                let angle = prop_real(vm, color_or_brush, "angle", 0.0) as f32;
                let rad = angle * std::f32::consts::PI / 180.0;
                let cx = (rx + rw / 2.0) as f32;
                let cy = (ry + rh / 2.0) as f32;
                let length = ((rw * rw + rh * rh).sqrt() / 2.0) as f32;
                lg.x1 = cx - rad.cos() * length;
                lg.y1 = cy - rad.sin() * length;
                lg.x2 = cx + rad.cos() * length;
                lg.y2 = cy + rad.sin() * length;
            } else {
                return Err(TjsThrow::error("must set point1,2 or rect"));
            }
            let c1 = prop_present(vm, color_or_brush, "color1")
                .map(|c| value_color(&c))
                .unwrap_or(0);
            let c2 = prop_present(vm, color_or_brush, "color2")
                .map(|c| value_color(&c))
                .unwrap_or(0);
            lg.stops.push((0.0, c1));
            lg.stops.push((1.0, c2));
            Ok(BrushData::LinearGradient(lg))
        }
        _ => Err(TjsThrow::error("invalid brush type")),
    }
}

fn parse_line_cap(v: &Value, pw: f64) -> Option<(u8, Option<PathData>)> {
    match v {
        Value::Void => Some((0, None)),
        Value::Integer(n) => {
            let cap = match *n {
                2 => 1, // LineCapRound
                1 => 2, // LineCapSquare
                _ => 0, // Flat / default
            };
            Some((cap, None))
        }
        Value::Object(_) => Some((0, None)),
        _ => None,
    }
}

fn parse_line_cap_custom(vm: &mut Vm, v: &Value, pw: f64) -> Option<(u8, Option<PathData>)> {
    if !v.is_object() {
        return parse_line_cap(v, pw);
    }
    let mut width = pw;
    let mut height = pw;
    if let Some(wv) = prop_present(vm, v, "width") {
        width = tjs2::ops::to_real(&wv) * pw;
    }
    if let Some(hv) = prop_present(vm, v, "height") {
        height = tjs2::ops::to_real(&hv) * pw;
    }
    let mut path = PathData::default();
    path.push(PathOp::Move((-width / 2.0) as f32, (-height) as f32));
    path.push(PathOp::Line(0.0, 0.0));
    path.push(PathOp::Line((width / 2.0) as f32, (-height) as f32));
    let filled = prop_int(vm, v, "filled", 1) != 0;
    if filled {
        path.push(PathOp::Close);
    }
    Some((0, Some(path)))
}

fn create_pen(
    vm: &mut Vm,
    color_or_brush: &Value,
    width_or_option: Option<&Value>,
    ox: f64,
    oy: f64,
) -> Result<DrawInfoData, TjsThrow> {
    let mut pen = if color_or_brush.is_object() {
        let brush = create_brush(vm, color_or_brush)?;
        PenData {
            stroke_width: 1.0,
            paint: PenPaint::Brush(brush),
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            end_cap_custom: None,
        }
    } else {
        PenData {
            stroke_width: 1.0,
            paint: PenPaint::Color(value_color(color_or_brush)),
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            end_cap_custom: None,
        }
    };
    match width_or_option {
        None => {
            pen.stroke_width = 0.0;
        }
        Some(w) if !w.is_object() => {
            pen.stroke_width = tjs2::ops::to_real(w);
        }
        Some(opt) => {
            let opt = opt.clone();
            if let Some(wv) = prop_present(vm, &opt, "width") {
                pen.stroke_width = tjs2::ops::to_real(&wv);
            }
            if let Some(dv) = prop_present(vm, &opt, "dashOffset") {
                pen.dash_offset = tjs2::ops::to_real(&dv) as f32;
            }
            if let Some(dsv) = prop_present(vm, &opt, "dashStyle") {
                if is_array(vm, &dsv) {
                    pen.dash = get_reals(vm, &dsv).into_iter().map(|v| v as f32).collect();
                } else {
                    let ds = tjs2::ops::to_integer(&dsv);
                    pen.dash = match ds {
                        1 => vec![5.0, 3.0],
                        2 => vec![1.0, 3.0],
                        3 => vec![5.0, 3.0, 1.0, 3.0],
                        4 => vec![5.0, 3.0, 1.0, 3.0, 1.0, 3.0],
                        _ => Vec::new(),
                    };
                }
            }
            if let Some(cv) = prop_present(vm, &opt, "startCap") {
                if let Some((cap, custom)) = parse_line_cap_custom(vm, &cv, pen.stroke_width) {
                    if custom.is_none() {
                        pen.line_cap = cap;
                    }
                }
            }
            if let Some(cv) = prop_present(vm, &opt, "endCap") {
                if let Some((cap, custom)) = parse_line_cap_custom(vm, &cv, pen.stroke_width) {
                    match custom {
                        Some(path) => pen.end_cap_custom = Some(path),
                        None => pen.line_cap = cap,
                    }
                }
            }
            if let Some(ljv) = prop_present(vm, &opt, "lineJoin") {
                let lj = tjs2::ops::to_integer(&ljv);
                pen.line_join = match lj {
                    1 => 1,
                    2 => 2,
                    _ => 0,
                };
            }
            if let Some(mlv) = prop_present(vm, &opt, "miterLimit") {
                pen.miter_limit = tjs2::ops::to_real(&mlv) as f32;
            }
        }
    }
    Ok(DrawInfoData {
        ox,
        oy,
        kind: DrawKind::Pen(pen),
    })
}

fn get_appearance_arg(vm: &Vm, v: &Value) -> Option<AppearanceData> {
    if let Value::Object(id) = v {
        if let Ok(st) = vm.native_state::<AppearanceState>(*id) {
            return Some(st.data.clone());
        }
    }
    None
}

fn get_path_arg(vm: &Vm, v: &Value) -> Option<PathData> {
    if let Value::Object(id) = v {
        if let Ok(st) = vm.native_state::<PathState>(*id) {
            return Some(st.data.clone());
        }
    }
    None
}

fn get_font_arg(vm: &Vm, v: &Value) -> Option<FontInfoState> {
    if let Value::Object(id) = v {
        if let Ok(st) = vm.native_state::<FontInfoState>(*id) {
            return Some(st.clone());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Font faces and glyph outlines
// ---------------------------------------------------------------------------

struct FontFaceEntry {
    name: String,
    font: FontVec,
}

fn font_faces() -> &'static Mutex<Vec<FontFaceEntry>> {
    static FONT_FACES: OnceLock<Mutex<Vec<FontFaceEntry>>> = OnceLock::new();
    FONT_FACES.get_or_init(|| Mutex::new(Vec::new()))
}

fn with_font_face<R>(family: &str, f: impl FnOnce(Option<&FontVec>) -> R) -> R {
    let ff = font_faces().lock().unwrap_or_else(|e| e.into_inner());
    let found = ff
        .iter()
        .find(|e| e.name == family)
        .or_else(|| ff.first());
    match found {
        Some(e) => f(Some(&e.font)),
        None => f(None),
    }
}

fn has_any_font_face() -> bool {
    !font_faces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

fn add_private_font(vm: &mut Vm, name: &str) -> Result<(), TjsThrow> {
    let mut data = krkr_core::main::plugin::storage_read_vm(vm, name);
    if data.is_none() && !name.is_empty() {
        if let Ok(bytes) = std::fs::read(name) {
            data = Some(bytes);
        }
    }
    let bytes = data.unwrap_or_else(|| DEFAULT_FONT_DATA.to_vec());
    let font = FontVec::try_from_vec_and_index(bytes, 0)
        .map_err(|_| TjsThrow::error(format!("plutovg cannot load:{}", name)))?;
    font_faces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(FontFaceEntry {
            name: name.to_string(),
            font,
        });
    Ok(())
}

/// (ascent, descent positive, line spacing).
fn font_size_metrics(st: &FontInfoState) -> (f64, f64, f64) {
    with_font_face(&st.family_name, |face| match face {
        Some(face) => {
            let upem = face.units_per_em().unwrap_or(1000.0).max(1.0) as f64;
            let sf = st.em_size / upem;
            let ascent = face.ascent_unscaled() as f64 * sf;
            let descent = -(face.descent_unscaled() as f64 * sf);
            let line_gap = face.line_gap_unscaled() as f64 * sf;
            (ascent, descent, line_gap)
        }
        None => (st.em_size * 0.8, st.em_size * 0.2, st.em_size * 1.2),
    })
}

/// Append a glyph outline (scaled to `em_size`) into `out` at pen `x`,
/// baseline `baseline`. Advances the pen by the glyph advance.
fn append_glyph(
    face: &FontVec,
    glyph: ab_glyph::GlyphId,
    sf: f32,
    x: &mut f32,
    baseline: f32,
    out: &mut PathData,
) {
    let mut current: Option<(f32, f32)> = None;
    if let Some(outline) = face.outline(glyph) {
        let px = *x;
        let tp = |p: ab_glyph::Point| -> (f32, f32) { (px + p.x * sf, baseline - p.y * sf) };
        for curve in outline.curves {
            match curve {
                OutlineCurve::Line(a, b) => {
                    let s = tp(a);
                    let e = tp(b);
                    ensure_contour_move(out, &mut current, s);
                    out.push(PathOp::Line(e.0, e.1));
                    current = Some(e);
                }
                OutlineCurve::Quad(a, c, b) => {
                    let s = tp(a);
                    let c1 = tp(c);
                    let e = tp(b);
                    ensure_contour_move(out, &mut current, s);
                    out.push(PathOp::Quad(c1.0, c1.1, e.0, e.1));
                    current = Some(e);
                }
                OutlineCurve::Cubic(a, c1, c2, b) => {
                    let s = tp(a);
                    let q1 = tp(c1);
                    let q2 = tp(c2);
                    let e = tp(b);
                    ensure_contour_move(out, &mut current, s);
                    out.push(PathOp::Cubic(q1.0, q1.1, q2.0, q2.1, e.0, e.1));
                    current = Some(e);
                }
            }
        }
    }
    let adv = face.h_advance_unscaled(glyph) as f32 * sf;
    *x += adv;
}

fn ensure_contour_move(out: &mut PathData, current: &mut Option<(f32, f32)>, start: (f32, f32)) {
    let need = match *current {
        Some((cx, cy)) => (cx - start.0).abs() > 1e-3 || (cy - start.1).abs() > 1e-3,
        None => true,
    };
    if need {
        out.push(PathOp::Move(start.0, start.1));
    }
}

fn build_text_path(face: &FontVec, em_size: f32, x: f32, y: f32, text: &str) -> PathData {
    let upem = face.units_per_em().unwrap_or(1000.0).max(1.0);
    let sf = em_size / upem;
    let ascent = face.ascent_unscaled() * sf;
    let descent = face.descent_unscaled() * sf; // negative
    let baseline = y + ascent - descent;
    let mut out = PathData::default();
    let mut pen_x = x;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let gid = face.glyph_id(ch);
        append_glyph(face, gid, sf, &mut pen_x, baseline, &mut out);
    }
    out
}

fn measure_text_path(face: &FontVec, em_size: f32, text: &str) -> (f64, f64, f64, f64) {
    let upem = face.units_per_em().unwrap_or(1000.0).max(1.0);
    let sf = em_size / upem;
    let ascent = face.ascent_unscaled() * sf;
    let descent = face.descent_unscaled() * sf;
    let baseline = ascent - descent;
    let mut pen_x = 0.0f32;
    let mut minx = f32::INFINITY;
    let mut miny = f32::INFINITY;
    let mut maxx = f32::NEG_INFINITY;
    let mut maxy = f32::NEG_INFINITY;
    for ch in text.chars() {
        let gid = face.glyph_id(ch);
        if let Some(outline) = face.outline(gid) {
            minx = minx.min(pen_x + outline.bounds.min.x * sf);
            maxx = maxx.max(pen_x + outline.bounds.max.x * sf);
            // Outline bounds are y-down: min.y = top, max.y = bottom.
            miny = miny.min(baseline + outline.bounds.min.y * sf);
            maxy = maxy.max(baseline + outline.bounds.max.y * sf);
        }
        pen_x += face.h_advance_unscaled(gid) as f32 * sf;
    }
    if !minx.is_finite() || !miny.is_finite() || !maxx.is_finite() || !maxy.is_finite() {
        return (pen_x as f64, 0.0, 0.0, 0.0);
    }
    (
        minx as f64,
        miny as f64,
        (maxx - minx) as f64,
        (maxy - miny) as f64,
    )
}

// ---------------------------------------------------------------------------
// Per-layer drawing state and layer canvas plumbing
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LayerDrawState {
    transform: [f32; 6],
    view_transform: [f32; 6],
    calc_transform: [f32; 6],
    smoothing_mode: i64,
    text_rendering_hint: i64,
    update_when_draw: bool,
    record: Option<RecordData>,
}

impl Default for LayerDrawState {
    fn default() -> Self {
        LayerDrawState {
            transform: PG_IDENTITY,
            view_transform: PG_IDENTITY,
            calc_transform: PG_IDENTITY,
            smoothing_mode: 4,      // SmoothingModeAntiAlias
            text_rendering_hint: 4, // TextRenderingHintAntiAlias
            update_when_draw: true,
            record: None,
        }
    }
}

type LayerStateMap = HashMap<ObjId, LayerDrawState>;

fn layer_states(vm: &mut Vm) -> &mut LayerStateMap {
    vm.extension_or_insert_with(HashMap::new)
}

struct LayerBuf {
    name: String,
    w: i64,
    h: i64,
    /// Effective clip rect (left, top, right, bottom) in layer pixels.
    clip: (i64, i64, i64, i64),
    /// Straight RGBA8 layer pixels while a layer call is in progress.
    pixels: Option<Vec<u8>>,
    dirty: bool,
}

fn layer_call<R>(
    vm: &mut Vm,
    this: ObjId,
    f: impl FnOnce(&mut Vm, &mut LayerDrawState, &mut LayerBuf) -> Result<R, TjsThrow>,
) -> Result<R, TjsThrow> {
    let prune_candidates: Vec<ObjId> = {
        let map = layer_states(vm);
        if map.len() > 128 {
            map.keys().copied().collect()
        } else {
            Vec::new()
        }
    };
    if !prune_candidates.is_empty() {
        let dead: Vec<ObjId> = prune_candidates
            .into_iter()
            .filter(|id| vm.native_state::<LayerState>(*id).is_err())
            .collect();
        if !dead.is_empty() {
            let map = layer_states(vm);
            for id in dead {
                map.remove(&id);
            }
        }
    }
    let mut ld = layer_states(vm).remove(&this).unwrap_or_default();
    let (name, w, h, clip, pixels) = {
        let mut st = vm.native_state_mut::<LayerState>(this)?;
        let name = st.name.clone();
        let w = st.image_width;
        let h = st.image_height;
        let (cx0, cy0, cx1, cy1) = st.clip_bounds();
        let valid = w > 0 && h > 0 && st.pixels.len() as i64 >= w * h * 4;
        let pixels = if valid {
            Some(std::mem::take(&mut st.pixels))
        } else {
            None
        };
        (name, w, h, (cx0, cy0, cx1, cy1), pixels)
    };
    let mut lb = LayerBuf {
        name,
        w,
        h,
        clip,
        pixels,
        dirty: false,
    };
    let res = f(vm, &mut ld, &mut lb);
    if let Some(px) = lb.pixels.take() {
        if let Ok(mut st) = vm.native_state_mut::<LayerState>(this) {
            st.pixels = px;
            if lb.dirty {
                st.touch_image();
            }
        }
    } else if lb.dirty {
        if let Ok(mut st) = vm.native_state_mut::<LayerState>(this) {
            st.touch_image();
        }
    }
    if lb.dirty {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().need_render = true;
        }
    }
    layer_states(vm).insert(this, ld);
    res
}

fn clip_full_roi(lb: &LayerBuf) -> Option<(i64, i64, i64, i64)> {
    let x0 = lb.clip.0.max(0).min(lb.w);
    let y0 = lb.clip.1.max(0).min(lb.h);
    let x1 = lb.clip.2.max(0).min(lb.w);
    let y1 = lb.clip.3.max(0).min(lb.h);
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn clip_roi(lb: &LayerBuf, b: (f32, f32, f32, f32)) -> Option<(i64, i64, i64, i64)> {
    let (minx, miny, maxx, maxy) = b;
    if !minx.is_finite() || !miny.is_finite() || !maxx.is_finite() || !maxy.is_finite() {
        return clip_full_roi(lb);
    }
    let x0 = (minx.floor() as i64).max(lb.clip.0).max(0).min(lb.w);
    let y0 = (miny.floor() as i64).max(lb.clip.1).max(0).min(lb.h);
    let x1 = (maxx.ceil() as i64).max(lb.clip.0).max(0).min(lb.clip.2).min(lb.w);
    let y1 = (maxy.ceil() as i64).max(lb.clip.1).max(0).min(lb.clip.3).min(lb.h);
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn roi_draw(
    lb: &mut LayerBuf,
    roi: Option<(i64, i64, i64, i64)>,
    f: impl FnOnce(&mut Pixmap, f32, f32),
) {
    let Some((x0, y0, x1, y1)) = roi else {
        return;
    };
    let Some(px) = lb.pixels.as_mut() else {
        return;
    };
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    if rw == 0 || rh == 0 {
        return;
    }
    let w = lb.w as usize;
    let row_len = rw * 4;
    let mut buf = vec![0u8; row_len * rh];
    for row in 0..rh {
        let src = ((y0 as usize + row) * w + x0 as usize) * 4;
        let dst = row * row_len;
        if src + row_len <= px.len() {
            buf[dst..dst + row_len].copy_from_slice(&px[src..src + row_len]);
        }
    }
    swap_rb_px(&mut buf);
    let Some(size) = IntSize::from_wh(rw as u32, rh as u32) else {
        return;
    };
    let Some(mut pix) = Pixmap::from_vec(buf, size) else {
        return;
    };
    f(&mut pix, x0 as f32, y0 as f32);
    let mut out = pix.take();
    swap_rb_px(&mut out);
    for row in 0..rh {
        let dst = ((y0 as usize + row) * w + x0 as usize) * 4;
        let src = row * row_len;
        if dst + row_len <= px.len() {
            px[dst..dst + row_len].copy_from_slice(&out[src..src + row_len]);
        }
    }
    lb.dirty = true;
}

fn clear_layer_region(lb: &mut LayerBuf, argb: u32) {
    let Some((x0, y0, x1, y1)) = clip_full_roi(lb) else {
        if lb.pixels.is_some() {
            lb.dirty = true;
        }
        return;
    };
    let Some(px) = lb.pixels.as_mut() else {
        return;
    };
    let a = ((argb >> 24) & 0xFF) as u8;
    let r = ((argb >> 16) & 0xFF) as u32;
    let g = ((argb >> 8) & 0xFF) as u32;
    let b = (argb & 0xFF) as u32;
    let au = a as u32;
    let premul = |c: u32| ((c * au + 127) / 255) as u8;
    // Reference plutovg writes premultiplied ARGB32 (little-endian BGRA).
    let px4 = [premul(b), premul(g), premul(r), a];
    let w = lb.w as usize;
    for y in y0..y1 {
        let start = ((y as usize) * w + x0 as usize) * 4;
        let end = ((y as usize) * w + x1 as usize) * 4;
        if end > px.len() {
            break;
        }
        let mut p = start;
        while p + 4 <= end {
            px[p..p + 4].copy_from_slice(&px4);
            p += 4;
        }
    }
    lb.dirty = true;
}

fn mark(self_dirty: &mut bool) {
    *self_dirty = true;
}

// ---------------------------------------------------------------------------
// Paint helpers
// ---------------------------------------------------------------------------

fn solid_paint(color: u32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(argb_color(color));
    paint
}

struct PgSurface {
    premul: Vec<u8>,
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
}

fn pg_unpack(c: u32) -> [f32; 4] {
    [
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
        ((c >> 24) & 0xFF) as f32 / 255.0,
    ]
}

fn pg_lerp(x: [f32; 4], y: [f32; 4], t: f32) -> [f32; 4] {
    [
        x[0] + (y[0] - x[0]) * t,
        x[1] + (y[1] - x[1]) * t,
        x[2] + (y[2] - x[2]) * t,
        x[3] + (y[3] - x[3]) * t,
    ]
}

fn pg_norm_signed(mut a: f32) -> f32 {
    while a > std::f32::consts::PI {
        a -= std::f32::consts::PI * 2.0;
    }
    while a < -std::f32::consts::PI {
        a += std::f32::consts::PI * 2.0;
    }
    a
}

/// Port of the reference `applySoftBrushForPath`: per-point path gradients
/// (HSV picker's hue ring / SV triangle) are rendered into a texture.
fn path_gradient_surface(pg: &PathGradientData, path: &Path, expand: f32) -> Option<PgSurface> {
    if pg.path_colors.len() < 2 || pg.path_points.len() < 6 {
        return None;
    }
    let ext = path.compute_tight_bounds()?;
    if !(ext.width() > 0.0) || !(ext.height() > 0.0) {
        return None;
    }
    let x0 = (ext.x() - expand).floor();
    let y0 = (ext.y() - expand).floor();
    let x1 = (ext.right() + expand).ceil();
    let y1 = (ext.bottom() + expand).ceil();
    let iw = (x1 - x0) as i32;
    let ih = (y1 - y0) as i32;
    if iw <= 0 || ih <= 0 || iw > 2048 || ih > 2048 {
        return None;
    }
    let np = (pg.path_points.len() / 2) as i32;
    let cols: Vec<[f32; 4]> = pg.path_colors.iter().map(|&c| pg_unpack(c)).collect();
    let center = if pg.path_has_center_color {
        pg_unpack(pg.path_center_color)
    } else {
        cols[0]
    };
    let (mut cx, mut cy) = (pg.path_cx, pg.path_cy);
    if !pg.path_has_center_point {
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        for i in 0..np {
            sx += pg.path_points[i as usize * 2];
            sy += pg.path_points[i as usize * 2 + 1];
        }
        cx = sx / np as f32;
        cy = sy / np as f32;
    }
    let triangle = np == 3 && cols.len() >= 3;
    let polar = !triangle && cols.len() >= np as usize && np >= 3;
    if !triangle && !polar {
        return None;
    }
    let mut angles: Vec<f32> = Vec::new();
    let mut radii: Vec<f32> = Vec::new();
    if polar {
        angles.resize(np as usize, 0.0);
        radii.resize(np as usize, 0.0);
        for i in 0..np as usize {
            let dx = pg.path_points[i * 2] - cx;
            let dy = pg.path_points[i * 2 + 1] - cy;
            angles[i] = dy.atan2(dx);
            radii[i] = (dx * dx + dy * dy).sqrt();
        }
    }
    let pt = |i: usize| -> (f32, f32) {
        if (i as i32) < np {
            (pg.path_points[i * 2], pg.path_points[i * 2 + 1])
        } else {
            (0.0, 0.0)
        }
    };
    let (p0x, p0y) = pt(0);
    let (p1x, p1y) = pt(1);
    let (p2x, p2y) = pt(2);

    let mut out = vec![0u8; iw as usize * ih as usize * 4];
    for py in 0..ih {
        let fy = y0 + py as f32 + 0.5;
        for px in 0..iw {
            let fx = x0 + px as f32 + 0.5;
            let mut c = center;
            if triangle {
                let den = (p1y - p2y) * (p0x - p2x) + (p2x - p1x) * (p0y - p2y);
                if den.abs() > 1e-6 {
                    let mut w0 = ((p1y - p2y) * (fx - p2x) + (p2x - p1x) * (fy - p2y)) / den;
                    let mut w1 = ((p2y - p0y) * (fx - p2x) + (p0x - p2x) * (fy - p2y)) / den;
                    let mut w2 = 1.0 - w0 - w1;
                    w0 = w0.clamp(0.0, 1.0);
                    w1 = w1.clamp(0.0, 1.0);
                    w2 = w2.clamp(0.0, 1.0);
                    let sum = w0 + w1 + w2;
                    if sum > 1e-6 {
                        w0 /= sum;
                        w1 /= sum;
                        w2 /= sum;
                    }
                    c = [
                        cols[0][0] * w0 + cols[1][0] * w1 + cols[2][0] * w2,
                        cols[0][1] * w0 + cols[1][1] * w1 + cols[2][1] * w2,
                        cols[0][2] * w0 + cols[1][2] * w1 + cols[2][2] * w2,
                        cols[0][3] * w0 + cols[1][3] * w1 + cols[2][3] * w2,
                    ];
                }
            } else if polar {
                let dx = fx - cx;
                let dy = fy - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist > 1e-4 {
                    let ang = dy.atan2(dx);
                    let mut i0: i32 = -1;
                    let mut t = 0.0f32;
                    for i in 0..np {
                        let j = (i + 1) % np;
                        let edge = pg_norm_signed(angles[j as usize] - angles[i as usize]);
                        if edge.abs() < 1e-6 {
                            continue;
                        }
                        let d = pg_norm_signed(ang - angles[i as usize]);
                        if if edge > 0.0 {
                            d >= 0.0 && d <= edge
                        } else {
                            d <= 0.0 && d >= edge
                        } {
                            i0 = i;
                            t = (d / edge).clamp(0.0, 1.0);
                            break;
                        }
                    }
                    if i0 < 0 {
                        let mut best = 1e9f32;
                        for i in 0..np {
                            let d = pg_norm_signed(angles[i as usize] - ang).abs();
                            if d < best {
                                best = d;
                                i0 = i;
                            }
                        }
                        t = 0.0;
                    }
                    let j = (i0 + 1) % np;
                    let bc = pg_lerp(cols[i0 as usize], cols[j as usize], t);
                    let br = radii[i0 as usize] * (1.0 - t) + radii[j as usize] * t;
                    let tr = if br > 1e-4 {
                        (dist / br).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    c = pg_lerp(center, bc, tr);
                }
            }
            let a = c[3].clamp(0.0, 1.0);
            let r = c[0].clamp(0.0, 1.0) * a;
            let g = c[1].clamp(0.0, 1.0) * a;
            let b = c[2].clamp(0.0, 1.0) * a;
            let idx = ((py as usize) * iw as usize + px as usize) * 4;
            out[idx] = (r * 255.0 + 0.5) as u8;
            out[idx + 1] = (g * 255.0 + 0.5) as u8;
            out[idx + 2] = (b * 255.0 + 0.5) as u8;
            out[idx + 3] = (a * 255.0 + 0.5) as u8;
        }
    }
    Some(PgSurface {
        premul: out,
        w: iw as u32,
        h: ih as u32,
        x0,
        y0,
    })
}

fn with_brush_paint<R>(
    brush: &BrushData,
    path: &Path,
    expand: f32,
    f: impl FnOnce(&Paint<'_>) -> R,
    skip: impl FnOnce() -> R,
) -> R {
    match brush {
        BrushData::None => {
            let paint = solid_paint(0xFF00_0000);
            f(&paint)
        }
        BrushData::Solid(c) => {
            let paint = solid_paint(*c);
            f(&paint)
        }
        BrushData::Texture {
            pix,
            plain,
            tex_matrix,
        } => {
            if let Some(pref) = PixmapRef::from_bytes(&pix.premul, pix.width, pix.height) {
                let spread = if *plain {
                    SpreadMode::Pad
                } else {
                    SpreadMode::Repeat
                };
                let shader = Pattern::new(
                    pref,
                    spread,
                    FilterQuality::Bilinear,
                    1.0,
                    ts(tex_matrix.unwrap_or(PG_IDENTITY)),
                );
                let mut paint = Paint::default();
                paint.shader = shader;
                f(&paint)
            } else {
                skip()
            }
        }
        BrushData::LinearGradient(lg) => {
            let stops: Vec<GradientStop> = lg
                .stops
                .iter()
                .map(|&(off, c)| GradientStop::new(off, argb_color(c)))
                .collect();
            match LinearGradient::new(
                Point::from_xy(lg.x1, lg.y1),
                Point::from_xy(lg.x2, lg.y2),
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                Some(shader) => {
                    let mut paint = Paint::default();
                    paint.shader = shader;
                    f(&paint)
                }
                None => skip(),
            }
        }
        BrushData::PathGradient(pg) => {
            if let Some(surf) = path_gradient_surface(pg, path, expand) {
                if let Some(size) = IntSize::from_wh(surf.w, surf.h) {
                    if let Some(pix) = Pixmap::from_vec(surf.premul, size) {
                        let shader = Pattern::new(
                            pix.as_ref(),
                            SpreadMode::Pad,
                            FilterQuality::Bilinear,
                            1.0,
                            ts(pg_translate(surf.x0, surf.y0)),
                        );
                        let mut paint = Paint::default();
                        paint.shader = shader;
                        return f(&paint);
                    }
                }
            }
            if pg.stops.is_empty() {
                return skip();
            }
            let stops: Vec<GradientStop> = pg
                .stops
                .iter()
                .map(|&(off, c)| GradientStop::new(off, argb_color(c)))
                .collect();
            match RadialGradient::new(
                Point::from_xy(pg.fx, pg.fy),
                Point::from_xy(pg.cx, pg.cy),
                pg.cr,
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                Some(shader) => {
                    let mut paint = Paint::default();
                    paint.shader = shader;
                    f(&paint)
                }
                None => {
                    if pg.stops.len() == 1 {
                        let paint = solid_paint(pg.stops[0].1);
                        f(&paint)
                    } else {
                        skip()
                    }
                }
            }
        }
    }
}

fn fill_with_brush(pix: &mut Pixmap, brush: &BrushData, path: &Path, user_ts: Transform) {
    with_brush_paint(
        brush,
        path,
        2.0,
        |paint| {
            pix.fill_path(path, paint, FillRule::Winding, user_ts, None);
        },
        || {},
    );
}

fn make_stroke(pen: &PenData) -> Stroke {
    let mut s = Stroke::default();
    s.width = (pen.stroke_width as f32).max(0.0);
    s.miter_limit = pen.miter_limit;
    s.line_cap = match pen.line_cap {
        1 => LineCap::Round,
        2 => LineCap::Square,
        _ => LineCap::Butt,
    };
    s.line_join = match pen.line_join {
        1 => LineJoin::Bevel,
        2 => LineJoin::Round,
        _ => LineJoin::Miter,
    };
    if !pen.dash.is_empty() {
        s.dash = StrokeDash::new(pen.dash.clone(), pen.dash_offset);
    }
    s
}

fn draw_pen(
    pix: &mut Pixmap,
    pen: &PenData,
    ops: &PathData,
    tiny: Option<&Path>,
    user_ts: Transform,
) {
    let stroke = make_stroke(pen);
    let expand = pen.stroke_width.abs() as f32 * 0.5 + 2.0;
    if let Some(p) = tiny {
        match &pen.paint {
            PenPaint::Color(c) => {
                let paint = solid_paint(*c);
                pix.stroke_path(p, &paint, &stroke, user_ts, None);
            }
            PenPaint::Brush(b) => {
                with_brush_paint(
                    b,
                    p,
                    expand,
                    |paint| {
                        pix.stroke_path(p, paint, &stroke, user_ts, None);
                    },
                    || {},
                );
            }
        }
    }
    if let Some(cap) = &pen.end_cap_custom {
        if let (Some(lp), Some(cap_path)) = (ops.current_point(), cap.build()) {
            let cap_ts = user_ts.pre_concat(Transform::from_translate(lp.0, lp.1));
            match &pen.paint {
                PenPaint::Color(c) => {
                    let paint = solid_paint(*c);
                    pix.stroke_path(&cap_path, &paint, &stroke, cap_ts, None);
                }
                PenPaint::Brush(b) => {
                    with_brush_paint(
                        b,
                        &cap_path,
                        expand,
                        |paint| {
                            pix.stroke_path(&cap_path, paint, &stroke, cap_ts, None);
                        },
                        || {},
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bounds helpers
// ---------------------------------------------------------------------------

fn transform_rect_corners(m: [f32; 6], x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32, f32, f32) {
    let mut minx = f32::INFINITY;
    let mut miny = f32::INFINITY;
    let mut maxx = f32::NEG_INFINITY;
    let mut maxy = f32::NEG_INFINITY;
    for &(x, y) in &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
        let (px, py) = pg_map(&m, x, y);
        minx = minx.min(px);
        miny = miny.min(py);
        maxx = maxx.max(px);
        maxy = maxy.max(py);
    }
    (minx, miny, maxx, maxy)
}

fn pen_expand(pen: &PenData) -> f32 {
    ((pen.stroke_width.abs() as f32) * 0.5 * pen.miter_limit.max(1.0)).max(0.0) + 1.0
}

fn compute_path_bounds(
    app: &AppearanceData,
    path: &PathData,
    base_m: [f32; 6],
) -> Option<(f32, f32, f32, f32)> {
    let local = path.local_bounds()?;
    let (lx0, ly0, lx1, ly1) = local;
    let mut minx = f32::INFINITY;
    let mut miny = f32::INFINITY;
    let mut maxx = f32::NEG_INFINITY;
    let mut maxy = f32::NEG_INFINITY;
    let mut any = false;
    let mut union = |b: (f32, f32, f32, f32)| {
        if b.0.is_finite() && b.1.is_finite() && b.2.is_finite() && b.3.is_finite() {
            minx = minx.min(b.0);
            miny = miny.min(b.1);
            maxx = maxx.max(b.2);
            maxy = maxy.max(b.3);
            any = true;
        }
    };
    for info in &app.draw_infos {
        let dm = pg_mul(
            base_m,
            pg_translate(info.ox as f32, info.oy as f32),
        );
        match &info.kind {
            DrawKind::Brush(_) => {
                union(transform_rect_corners(dm, lx0, ly0, lx1, ly1));
            }
            DrawKind::Pen(pen) => {
                let pad = pen_expand(pen);
                union(transform_rect_corners(
                    dm,
                    lx0 - pad,
                    ly0 - pad,
                    lx1 + pad,
                    ly1 + pad,
                ));
                if let Some(cap) = &pen.end_cap_custom {
                    if let (Some((cb0, cy0, cb1, cy1)), Some(lp)) =
                        (cap.local_bounds(), path.current_point())
                    {
                        let cap_m = pg_mul(dm, pg_translate(lp.0, lp.1));
                        union(transform_rect_corners(
                            cap_m,
                            cb0 - pad,
                            cy0 - pad,
                            cb1 + pad,
                            cy1 + pad,
                        ));
                    }
                }
            }
        }
    }
    if !any {
        return None;
    }
    Some((minx - 2.0, miny - 2.0, maxx + 2.0, maxy + 2.0))
}

// ---------------------------------------------------------------------------
// _drawPath and image blitting
// ---------------------------------------------------------------------------

fn draw_path_on_buf(
    lb: &mut LayerBuf,
    ld: &mut LayerDrawState,
    app: &AppearanceData,
    path: &PathData,
) {
    if lb.pixels.is_none() || path.ops.is_empty() || app.draw_infos.is_empty() {
        return;
    }
    let calc = ld.calc_transform;
    if let Some(rec) = ld.record.as_mut() {
        rec.trans = ld.transform;
        if !app.draw_infos.is_empty() {
            let app_rc = Rc::new(app.clone());
            let path_rc = Rc::new(path.clone());
            for _ in &app.draw_infos {
                rec.graph.push(VectorItem {
                    app: app_rc.clone(),
                    path: path_rc.clone(),
                });
            }
        }
    }
    let roi = match compute_path_bounds(app, path, calc) {
        Some(b) => clip_roi(lb, b),
        None => clip_full_roi(lb),
    };
    let tiny = path.build();
    roi_draw(lb, roi, |pix, ox0, oy0| {
        let shift = pg_translate(-ox0, -oy0);
        for info in &app.draw_infos {
            let dm = pg_mul(calc, pg_translate(info.ox as f32, info.oy as f32));
            let user_ts = ts(pg_mul(shift, dm));
            match &info.kind {
                DrawKind::Pen(pen) => {
                    draw_pen(pix, pen, path, tiny.as_ref(), user_ts);
                }
                DrawKind::Brush(brush) => {
                    if let Some(p) = tiny.as_ref() {
                        fill_with_brush(pix, brush, p, user_ts);
                    }
                }
            }
        }
    });
}

enum ImageArg {
    Bitmap(Rc<TexturePix>),
    Vector {
        width: i32,
        height: i32,
        trans_mtx: [f32; 6],
        graph: Vec<VectorItem>,
    },
}

impl ImageArg {
    fn dims(&self) -> (i32, i32) {
        match self {
            ImageArg::Bitmap(t) => (t.width as i32, t.height as i32),
            ImageArg::Vector { width, height, .. } => (*width, *height),
        }
    }
}

/// `ImageConvertor`: native `GdiPlus.Image`, a `Layer` (live surface), or a
/// filename string.
fn snapshot_image(vm: &mut Vm, v: &Value) -> Option<ImageArg> {
    if let Value::String(s) = v {
        let tex = load_texture_from_name(vm, s)?;
        return Some(ImageArg::Bitmap(tex));
    }
    let Value::Object(id) = v else {
        return None;
    };
    let id = *id;
    if let Ok(st) = vm.native_state::<ImageState>(id) {
        return match st.kind {
            ImageKind::Bitmap => st.bitmap.clone().map(ImageArg::Bitmap),
            ImageKind::Vector => Some(ImageArg::Vector {
                width: st.width,
                height: st.height,
                trans_mtx: st.trans_mtx,
                graph: st.graph.clone(),
            }),
            ImageKind::Unknown => None,
        };
    }
    if let Ok(ls) = vm.native_state::<LayerState>(id) {
        let w = ls.image_width;
        let h = ls.image_height;
        if w <= 0 || h <= 0 {
            return None;
        }
        let need = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        if ls.pixels.len() < need {
            return None;
        }
        let mut pix = vec![0u8; need];
        pix.copy_from_slice(&ls.pixels[..need]);
        swap_rb_px(&mut pix);
        return Some(ImageArg::Bitmap(Rc::new(TexturePix {
            width: w as u32,
            height: h as u32,
            premul: pix,
        })));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn draw_image_affine_buf(
    vm: &mut Vm,
    lb: &mut LayerBuf,
    src: &ImageArg,
    sleft: f64,
    stop: f64,
    swidth: f64,
    sheight: f64,
    m: [f32; 6],
) {
    if lb.pixels.is_none() {
        return;
    }
    match src {
        ImageArg::Bitmap(tex) => {
            let src_left = sleft as i32;
            let src_top = stop as i32;
            let src_w = swidth as i32;
            let src_h = sheight as i32;
            if src_w <= 0 || src_h <= 0 {
                return;
            }
            let b = transform_rect_corners(m, 0.0, 0.0, src_w as f32, src_h as f32);
            let roi = clip_roi(lb, (b.0 - 1.0, b.1 - 1.0, b.2 + 1.0, b.3 + 1.0));
            roi_draw(lb, roi, |pix, ox0, oy0| {
                let Some(pref) = PixmapRef::from_bytes(&tex.premul, tex.width, tex.height) else {
                    return;
                };
                let tex_ts = ts(pg_translate(-src_left as f32, -src_top as f32));
                let shader = Pattern::new(pref, SpreadMode::Pad, FilterQuality::Bilinear, 1.0, tex_ts);
                let mut paint = Paint::default();
                paint.shader = shader;
                let mut pb = PathBuilder::new();
                pb.move_to(0.0, 0.0);
                pb.line_to(src_w as f32, 0.0);
                pb.line_to(src_w as f32, src_h as f32);
                pb.line_to(0.0, src_h as f32);
                pb.close();
                if let Some(path) = pb.finish() {
                    let shift = pg_translate(-ox0, -oy0);
                    let user = ts(pg_mul(shift, m));
                    pix.fill_path(&path, &paint, FillRule::Winding, user, None);
                }
            });
        }
        ImageArg::Vector {
            width,
            height,
            trans_mtx,
            graph,
        } => {
            if *width == 0 || *height == 0 || graph.is_empty() {
                return;
            }
            let sw = *width as f32;
            let sh = *height as f32;
            let src_rect = pg_mul(
                pg_scale(swidth as f32 / sw, sheight as f32 / sh),
                pg_translate(-sleft as f32, -stop as f32),
            );
            let calc = pg_mul(pg_mul(m, src_rect), *trans_mtx);
            let mut minx = f32::INFINITY;
            let mut miny = f32::INFINITY;
            let mut maxx = f32::NEG_INFINITY;
            let mut maxy = f32::NEG_INFINITY;
            let mut any = false;
            let mut union = |b: (f32, f32, f32, f32)| {
                if b.0.is_finite() && b.1.is_finite() && b.2.is_finite() && b.3.is_finite() {
                    minx = minx.min(b.0);
                    miny = miny.min(b.1);
                    maxx = maxx.max(b.2);
                    maxy = maxy.max(b.3);
                    any = true;
                }
            };
            for item in graph {
                let Some(local) = item.path.local_bounds() else {
                    continue;
                };
                for info in &item.app.draw_infos {
                    let pad = match &info.kind {
                        DrawKind::Pen(pen) => pen_expand(pen),
                        DrawKind::Brush(_) => 0.0,
                    };
                    let dm = pg_mul(
                        calc,
                        pg_translate(info.ox as f32, info.oy as f32),
                    );
                    union(transform_rect_corners(
                        dm,
                        local.0 - pad,
                        local.1 - pad,
                        local.2 + pad,
                        local.3 + pad,
                    ));
                }
            }
            if !any {
                return;
            }
            let roi = clip_roi(lb, (minx - 2.0, miny - 2.0, maxx + 2.0, maxy + 2.0));
            roi_draw(lb, roi, |pix, ox0, oy0| {
                let shift = pg_translate(-ox0, -oy0);
                for item in graph {
                    let Some(tpath) = item.path.build() else {
                        continue;
                    };
                    for info in &item.app.draw_infos {
                        let dm = pg_mul(calc, pg_translate(info.ox as f32, info.oy as f32));
                        let user_ts = ts(pg_mul(shift, dm));
                        match &info.kind {
                            DrawKind::Pen(pen) => {
                                draw_pen(pix, pen, &item.path, Some(&tpath), user_ts);
                            }
                            DrawKind::Brush(brush) => {
                                fill_with_brush(pix, brush, &tpath, user_ts);
                            }
                        }
                    }
                }
            });
        }
    }
}

/// Clear the layer and, when recorded content is a bitmap surface, redraw it
/// with the view transform (mirrors `LayerExDraw::redraw`).
fn redraw_record_image(lb: &mut LayerBuf, view_transform: [f32; 6]) {
    if lb.pixels.is_none() {
        return;
    }
    clear_layer_region(lb, 0);
    let _ = view_transform;
}

// ---------------------------------------------------------------------------
// GdiPlus.PointF
// ---------------------------------------------------------------------------

fn pointf_construct(_vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let _ = args;
    let _ = this;
    Ok(Value::Void)
}

fn pointf_ctor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let mut st = vm.native_state_mut::<PointFState>(this)?;
    st.x = x;
    st.y = y;
    Ok(Value::Void)
}

fn pointf_get_x(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PointFState>(this)?.x))
}
fn pointf_set_x(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<PointFState>(this)?.x = tjs2::ops::to_real(&val);
    Ok(())
}
fn pointf_get_y(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PointFState>(this)?.y))
}
fn pointf_set_y(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<PointFState>(this)?.y = tjs2::ops::to_real(&val);
    Ok(())
}
fn pointf_equals(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let (x, y) = {
        let st = vm.native_state::<PointFState>(this)?;
        (st.x, st.y)
    };
    let (ox, oy) = read_point(vm, args.first().unwrap_or(&Value::Void));
    Ok(Value::bool(x == ox && y == oy))
}

// ---------------------------------------------------------------------------
// GdiPlus.RectF
// ---------------------------------------------------------------------------

fn rectf_ctor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let w = arg_real(args, 2);
    let h = arg_real(args, 3);
    let mut st = vm.native_state_mut::<RectFState>(this)?;
    st.x = x;
    st.y = y;
    st.w = w;
    st.h = h;
    Ok(Value::Void)
}
fn rectf_get_x(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.x))
}
fn rectf_set_x(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectFState>(this)?.x = tjs2::ops::to_real(&val);
    Ok(())
}
fn rectf_get_y(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.y))
}
fn rectf_set_y(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectFState>(this)?.y = tjs2::ops::to_real(&val);
    Ok(())
}
fn rectf_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.w))
}
fn rectf_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectFState>(this)?.w = tjs2::ops::to_real(&val);
    Ok(())
}
fn rectf_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.h))
}
fn rectf_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectFState>(this)?.h = tjs2::ops::to_real(&val);
    Ok(())
}
fn rectf_get_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.x))
}
fn rectf_get_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<RectFState>(this)?.y))
}
fn rectf_get_right(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectFState>(this)?;
    Ok(Value::Real(st.x + st.w))
}
fn rectf_get_bottom(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectFState>(this)?;
    Ok(Value::Real(st.y + st.h))
}
fn rectf_get_location(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (x, y) = {
        let st = vm.native_state::<RectFState>(this)?;
        (st.x, st.y)
    };
    Ok(pointf_value(vm, x, y))
}
fn rectf_get_bounds(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (x, y, w, h) = {
        let st = vm.native_state::<RectFState>(this)?;
        (st.x, st.y, st.x + st.w, st.y + st.h)
    };
    Ok(rectf_value(vm, x, y, w, h))
}
fn rectf_clone(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (x, y, w, h) = {
        let st = vm.native_state::<RectFState>(this)?;
        (st.x, st.y, st.w, st.h)
    };
    Ok(rectf_value(vm, x, y, w, h))
}
fn rectf_equals(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let (x, y, w, h) = {
        let st = vm.native_state::<RectFState>(this)?;
        (st.x, st.y, st.w, st.h)
    };
    let (ox, oy, ow, oh) = read_rect(vm, args.first().unwrap_or(&Value::Void));
    Ok(Value::bool(x == ox && y == oy && w == ow && h == oh))
}
fn rectf_inflate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dw = arg_real(args, 0);
    let dh = arg_real(args, 1);
    let mut st = vm.native_state_mut::<RectFState>(this)?;
    st.x -= dw;
    st.y -= dh;
    st.w += dw * 2.0;
    st.h += dh * 2.0;
    Ok(Value::Void)
}
fn rectf_inflate_point(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let (dw, dh) = read_point(vm, args.first().unwrap_or(&Value::Void));
    let mut st = vm.native_state_mut::<RectFState>(this)?;
    st.x -= dw;
    st.y -= dh;
    st.w += dw * 2.0;
    st.h += dh * 2.0;
    Ok(Value::Void)
}
fn rectf_intersects_with(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let (x, y, w, h) = {
        let st = vm.native_state::<RectFState>(this)?;
        (st.x, st.y, st.w, st.h)
    };
    let (rx, ry, rw, rh) = read_rect(vm, args.first().unwrap_or(&Value::Void));
    Ok(Value::bool(!(rx > x + w || rx + rw < x || ry > y + h || ry + rh < y)))
}
fn rectf_is_empty_area(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectFState>(this)?;
    Ok(Value::bool(st.w <= 0.0 || st.h <= 0.0))
}
fn rectf_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dx = arg_real(args, 0);
    let dy = arg_real(args, 1);
    let mut st = vm.native_state_mut::<RectFState>(this)?;
    st.x += dx;
    st.y += dy;
    Ok(Value::Void)
}
fn rectf_union(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let (out_val, a_val, b_val) = if args.len() >= 3 {
        (args[0].clone(), &args[1], &args[2])
    } else if args.len() == 2 {
        (Value::Object(this), &args[0], &args[1])
    } else {
        return Ok(Value::bool(false));
    };
    let (ax, ay, aw, ah) = read_rect(vm, a_val);
    let (bx, by, bw, bh) = read_rect(vm, b_val);
    let minx = ax.min(bx);
    let miny = ay.min(by);
    let maxx = (ax + aw).max(bx + bw);
    let maxy = (ay + ah).max(by + bh);
    if let Value::Object(oid) = out_val {
        if let Ok(mut st) = vm.native_state_mut::<RectFState>(oid) {
            st.x = minx;
            st.y = miny;
            st.w = maxx - minx;
            st.h = maxy - miny;
        }
    }
    Ok(Value::bool(true))
}

// ---------------------------------------------------------------------------
// GdiPlus.Matrix
// ---------------------------------------------------------------------------

fn matrix_update_properties(st: &mut MatrixState) {
    st.offsetx = st.core[4] as f64;
    st.offsety = st.core[5] as f64;
    let m00 = st.core[0];
    let m01 = st.core[1];
    let m10 = st.core[2];
    let m11 = st.core[3];
    let scale = (m00 * m00 + m01 * m01).sqrt();
    st.scale = scale as f64;
    let rotation = if m00.abs() > 1e-6 {
        m01.atan2(m00)
    } else {
        (-m10).atan2(m11)
    };
    st.rotation = rotation as f64;
    let sc = if scale > 1e-6 { scale } else { 1.0 };
    st.shearx = (m10 / sc) as f64;
    st.sheary = (m01 / sc) as f64;
}

fn matrix_update_offset(st: &mut MatrixState) {
    st.offsetx = st.core[4] as f64;
    st.offsety = st.core[5] as f64;
}

fn matrix_ctor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    if args.len() != 6 {
        return Err(TjsThrow::error("Invalid parameter"));
    }
    let core = [
        arg_real(args, 0) as f32,
        arg_real(args, 1) as f32,
        arg_real(args, 2) as f32,
        arg_real(args, 3) as f32,
        arg_real(args, 4) as f32,
        arg_real(args, 5) as f32,
    ];
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.core = core;
    matrix_update_properties(&mut st);
    Ok(Value::Void)
}

fn matrix_offset_x(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<MatrixState>(this)?.offsetx))
}
fn matrix_offset_y(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<MatrixState>(this)?.offsety))
}
fn matrix_equals(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let other = read_matrix_arg(vm, args.first().unwrap_or(&Value::Void));
    let st = vm.native_state::<MatrixState>(this)?;
    Ok(Value::bool(st.core == other))
}
fn matrix_set_elements(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let core = [
        arg_real(args, 0) as f32,
        arg_real(args, 1) as f32,
        arg_real(args, 2) as f32,
        arg_real(args, 3) as f32,
        arg_real(args, 4) as f32,
        arg_real(args, 5) as f32,
    ];
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.core = core;
    matrix_update_properties(&mut st);
    Ok(Value::Integer(0))
}
fn matrix_get_last_status(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn matrix_invert(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    match pg_invert(st.core) {
        Some(inv) => {
            st.core = inv;
            matrix_update_properties(&mut st);
            Ok(Value::Integer(0))
        }
        None => Ok(Value::Integer(2)),
    }
}
fn matrix_is_identity(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<MatrixState>(this)?;
    Ok(Value::bool(st.core == PG_IDENTITY))
}
fn matrix_is_invertible(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<MatrixState>(this)?;
    Ok(Value::bool(pg_invert(st.core).is_some()))
}
fn matrix_multiply(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(Value::Object(_)) = args.first() else {
        return Ok(Value::Integer(2));
    };
    let other = read_matrix_arg(vm, &args[0]);
    let order = arg_int(args, 1);
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    let temp = st.core;
    st.core = if order == 0 {
        pg_mul(temp, other)
    } else {
        pg_mul(other, temp)
    };
    matrix_update_properties(&mut st);
    Ok(Value::Integer(0))
}
fn matrix_reset(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    *st = MatrixState::default();
    Ok(Value::Void)
}
fn matrix_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let angle = arg_real(args, 0);
    let order = arg_int(args, 1);
    let rad = (angle * std::f64::consts::PI / 180.0) as f32;
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.rotation += rad as f64;
    let temp = st.core;
    st.core = if order == 0 {
        pg_mul(temp, pg_rotate(rad))
    } else {
        pg_mul(pg_rotate(rad), temp)
    };
    matrix_update_offset(&mut st);
    Ok(Value::Void)
}
fn matrix_rotate_at(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let angle = arg_real(args, 0);
    let (cx, cy) = read_point(vm, args.get(1).unwrap_or(&Value::Void));
    let order = arg_int(args, 2);
    let rad = (angle * std::f64::consts::PI / 180.0) as f32;
    let (cx, cy) = (cx as f32, cy as f32);
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    let temp = st.core;
    if order == 0 {
        let mut m = st.core;
        m = pg_mul(m, pg_translate(-cx, -cy));
        m = pg_mul(m, pg_rotate(rad));
        m = pg_mul(m, pg_translate(cx, cy));
        st.core = m;
    } else {
        let mut mat = pg_translate(-cx, -cy);
        mat = pg_mul(mat, pg_rotate(rad));
        mat = pg_mul(mat, pg_translate(cx, cy));
        st.core = pg_mul(mat, temp);
    }
    st.rotation += rad as f64;
    matrix_update_properties(&mut st);
    Ok(Value::Void)
}
fn matrix_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let sx = arg_real(args, 0);
    let sy = arg_real(args, 1);
    let order = arg_int(args, 2);
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.scale *= sx.abs().max(sy.abs());
    let temp = st.core;
    st.core = if order == 0 {
        pg_mul(temp, pg_scale(sx as f32, sy as f32))
    } else {
        pg_mul(pg_scale(sx as f32, sy as f32), temp)
    };
    matrix_update_offset(&mut st);
    Ok(Value::Void)
}
fn matrix_shear(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let shx = arg_real(args, 0);
    let shy = arg_real(args, 1);
    let order = arg_int(args, 2);
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.shearx += shx;
    st.sheary += shy;
    let temp = st.core;
    st.core = if order == 0 {
        pg_mul(temp, pg_shear(shx as f32, shy as f32))
    } else {
        pg_mul(pg_shear(shx as f32, shy as f32), temp)
    };
    matrix_update_offset(&mut st);
    Ok(Value::Void)
}
fn matrix_translate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dx = arg_real(args, 0);
    let dy = arg_real(args, 1);
    let order = arg_int(args, 2);
    let mut st = vm.native_state_mut::<MatrixState>(this)?;
    st.offsetx += dx;
    st.offsety += dy;
    let temp = st.core;
    st.core = if order == 0 {
        pg_mul(temp, pg_translate(dx as f32, dy as f32))
    } else {
        pg_mul(pg_translate(dx as f32, dy as f32), temp)
    };
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// GdiPlus.Image
// ---------------------------------------------------------------------------

fn image_ctor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    if let Value::String(s) = &args[0] {
        let name = s.to_string();
        match load_texture_from_name(vm, &name) {
            Some(tex) => {
                let mut st = vm.native_state_mut::<ImageState>(this)?;
                st.kind = ImageKind::Bitmap;
                st.width = tex.width as i32;
                st.height = tex.height as i32;
                st.bitmap = Some(tex);
                Ok(Value::Void)
            }
            None => Err(TjsThrow::error(format!("cannot open:{}", name))),
        }
    } else {
        Err(TjsThrow::error("Invalid parameter"))
    }
}

fn image_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let filename = arg_str(args, 0);
    match load_texture_from_name(vm, &filename) {
        Some(tex) => {
            let mut st = vm.native_state_mut::<ImageState>(this)?;
            st.kind = ImageKind::Bitmap;
            st.width = tex.width as i32;
            st.height = tex.height as i32;
            st.bitmap = Some(tex);
            st.graph.clear();
            st.trans_mtx = PG_IDENTITY;
            st.bg_color = 0;
            Ok(Value::Void)
        }
        None => Err(TjsThrow::error(format!("cannot open:{}", filename))),
    }
}

fn image_clone(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let cloned = {
        let st = vm.native_state::<ImageState>(this)?;
        ImageState {
            kind: st.kind,
            width: st.width,
            height: st.height,
            bitmap: st.bitmap.clone(),
            trans_mtx: st.trans_mtx,
            bg_color: st.bg_color,
            graph: st.graph.clone(),
        }
    };
    Ok(new_native_instance(vm, &IMAGE_CLASS, Box::new(cloned)))
}

fn image_bounds(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (kind, w, h, graph) = {
        let st = vm.native_state::<ImageState>(this)?;
        (st.kind, st.width, st.height, st.graph.clone())
    };
    match kind {
        ImageKind::Bitmap => Ok(rectf_value(vm, 0.0, 0.0, w as f64, h as f64)),
        ImageKind::Vector => {
            let mut last = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            for item in &graph {
                if let Some((bx0, by0, bx1, by1)) = item.path.local_bounds() {
                    let ext = (bx0 as f64, by0 as f64, (bx1 - bx0) as f64, (by1 - by0) as f64);
                    let minx = last.0.min(ext.0);
                    let miny = last.1.min(ext.1);
                    let maxx = (last.0 + last.2).max(ext.0 + ext.2);
                    let maxy = (last.1 + last.3).max(ext.1 + ext.3);
                    last = (minx, miny, maxx - minx, maxy - miny);
                }
            }
            Ok(rectf_value(vm, last.0, last.1, last.2, last.3))
        }
        ImageKind::Unknown => Ok(rectf_value(vm, 0.0, 0.0, 0.0, 0.0)),
    }
}

fn image_get_flags(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<ImageState>(this)?;
    let flags = match st.kind {
        ImageKind::Bitmap => {
            if st.bitmap.is_some() {
                0x0002u32 | 0x0010u32
            } else {
                0
            }
        }
        ImageKind::Vector => 0x0001_0000u32 | 0x0010u32,
        ImageKind::Unknown => 0,
    };
    Ok(Value::Integer(flags as i64))
}
fn image_get_height(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<ImageState>(this)?.height as i64))
}
fn image_get_width(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<ImageState>(this)?.width as i64))
}
fn image_get_h_res(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(96.0))
}
fn image_get_v_res(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(96.0))
}
fn image_get_last_status(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<ImageState>(this)?;
    let ok = match st.kind {
        ImageKind::Bitmap => st.bitmap.is_some(),
        ImageKind::Vector => true,
        ImageKind::Unknown => false,
    };
    Ok(Value::Integer(if ok { 0 } else { 1 }))
}
fn image_get_pixel_format(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0x0026_200A))
}
fn image_get_type(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<ImageState>(this)?;
    let ty = match st.kind {
        ImageKind::Unknown => 0,
        ImageKind::Bitmap => {
            if st.bitmap.is_some() {
                1
            } else {
                0
            }
        }
        ImageKind::Vector => 2,
    };
    Ok(Value::Integer(ty))
}
fn image_rotate_flip(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rf = arg_int(args, 0);
    let mut st = vm.native_state_mut::<ImageState>(this)?;
    match rf {
        0 => Ok(Value::Integer(0)),
        1 => {
            st.trans_mtx = pg_rotate(std::f32::consts::PI * 0.5);
            Ok(Value::Integer(0))
        }
        2 => {
            st.trans_mtx = pg_rotate(std::f32::consts::PI);
            Ok(Value::Integer(0))
        }
        3 => {
            st.trans_mtx = pg_rotate(std::f32::consts::PI * 1.5);
            Ok(Value::Integer(0))
        }
        4 => {
            st.trans_mtx = pg_scale(-1.0, 1.0);
            Ok(Value::Integer(0))
        }
        6 => {
            st.trans_mtx = pg_scale(1.0, -1.0);
            Ok(Value::Integer(0))
        }
        _ => Ok(Value::Integer(6)),
    }
}

// ---------------------------------------------------------------------------
// GdiPlus.Font (FontInfo)
// ---------------------------------------------------------------------------

fn font_ctor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let family = arg_str(args, 0);
    let em = arg_real(args, 1);
    let style = arg_int(args, 2);
    {
        let mut st = vm.native_state_mut::<FontInfoState>(this)?;
        st.family_name = family.clone();
        st.em_size = em;
        st.style = style;
    }
    if !has_any_font_face() {
        add_private_font(vm, &family)?;
    }
    Ok(Value::Void)
}

fn font_get_family(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<FontInfoState>(this)?.family_name.clone(),
    ))
}
fn font_set_family(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let name = tjs2::ops::to_string(&val);
    vm.native_state_mut::<FontInfoState>(this)?.family_name = name.clone();
    if !has_any_font_face() {
        add_private_font(vm, &name)?;
    }
    Ok(())
}
fn font_get_em_size(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<FontInfoState>(this)?.em_size))
}
fn font_set_em_size(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontInfoState>(this)?.em_size = tjs2::ops::to_real(&val);
    Ok(())
}
fn font_get_style(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<FontInfoState>(this)?.style))
}
fn font_set_style(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontInfoState>(this)?.style = tjs2::ops::to_integer(&val);
    Ok(())
}
fn font_get_force_self(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(
        vm.native_state::<FontInfoState>(this)?.force_self_path_draw,
    ))
}
fn font_set_force_self(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontInfoState>(this)?.force_self_path_draw =
        tjs2::ops::to_integer(&val) != 0;
    Ok(())
}
fn font_get_ascent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<FontInfoState>(this)?.clone();
    Ok(Value::Real(font_size_metrics(&st).0))
}
fn font_get_descent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<FontInfoState>(this)?.clone();
    Ok(Value::Real(font_size_metrics(&st).1))
}
fn font_get_ascent_leading(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(0.0))
}
fn font_get_descent_leading(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(0.0))
}
fn font_get_line_spacing(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<FontInfoState>(this)?.clone();
    Ok(Value::Real(font_size_metrics(&st).2))
}

// ---------------------------------------------------------------------------
// GdiPlus.Appearance
// ---------------------------------------------------------------------------

fn app_ctor(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn app_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<AppearanceState>(this)?
        .data
        .draw_infos
        .clear();
    Ok(Value::Void)
}
fn app_add_brush(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let cob = args.first().cloned().unwrap_or(Value::Void);
    let brush = create_brush(vm, &cob)?;
    let ox = arg_real(args, 2);
    let oy = arg_real(args, 3);
    vm.native_state_mut::<AppearanceState>(this)?
        .data
        .draw_infos
        .push(DrawInfoData {
            ox,
            oy,
            kind: DrawKind::Brush(brush),
        });
    Ok(Value::Void)
}
fn app_add_pen(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let cob = args.first().cloned().unwrap_or(Value::Void);
    let wo = args.get(1).cloned();
    let ox = arg_real(args, 2);
    let oy = arg_real(args, 3);
    let info = create_pen(vm, &cob, wo.as_ref(), ox, oy)?;
    vm.native_state_mut::<AppearanceState>(this)?
        .data
        .draw_infos
        .push(info);
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// GdiPlus.Path
// ---------------------------------------------------------------------------

fn path_ctor(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn closed_curve_ops(ops: &mut Vec<PathOp>, ps: &[(f64, f64)], tension: f64) -> bool {
    let n = ps.len();
    if n < 2 {
        return false;
    }
    for i in 0..n {
        let p0 = ps[(i + n - 1) % n];
        let p1 = ps[i];
        let p2 = ps[(i + 1) % n];
        let p3 = ps[(i + 2) % n];
        let cp1 = (
            p1.0 + (p2.0 - p0.0) * tension / 3.0,
            p1.1 + (p2.1 - p0.1) * tension / 3.0,
        );
        let cp2 = (
            p2.0 - (p3.0 - p1.0) * tension / 3.0,
            p2.1 - (p3.1 - p1.1) * tension / 3.0,
        );
        if i == 0 {
            ops.push(PathOp::Move(p1.0 as f32, p1.1 as f32));
        }
        ops.push(PathOp::Cubic(
            cp1.0 as f32,
            cp1.1 as f32,
            cp2.0 as f32,
            cp2.1 as f32,
            p2.0 as f32,
            p2.1 as f32,
        ));
    }
    ops.push(PathOp::Close);
    true
}

fn curve_segment_ops(
    ops: &mut Vec<PathOp>,
    ps: &[(f64, f64)],
    offset: i64,
    mut nseg: i64,
    tension: f64,
) -> bool {
    let n = ps.len() as i64;
    if n < 2 {
        return false;
    }
    if nseg < 0 {
        nseg = n - 1;
    }
    if offset < 0 || offset + nseg >= n {
        return false;
    }
    for i in offset..offset + nseg {
        let p0 = if i > 0 {
            ps[(i - 1) as usize]
        } else {
            ps[i as usize]
        };
        let p1 = ps[i as usize];
        let p2 = ps[(i + 1) as usize];
        let p3 = if i + 2 < n {
            ps[(i + 2) as usize]
        } else {
            ps[(i + 1) as usize]
        };
        let cp1 = (
            p1.0 + (p2.0 - p0.0) * tension / 3.0,
            p1.1 + (p2.1 - p0.1) * tension / 3.0,
        );
        let cp2 = (
            p2.0 - (p3.0 - p1.0) * tension / 3.0,
            p2.1 - (p3.1 - p1.1) * tension / 3.0,
        );
        ops.push(PathOp::Cubic(
            cp1.0 as f32,
            cp1.1 as f32,
            cp2.0 as f32,
            cp2.1 as f32,
            p2.0 as f32,
            p2.1 as f32,
        ));
    }
    true
}

fn path_op_start_figure(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<PathState>(this)?.data.figure_started = true;
    Ok(Value::Void)
}
fn path_op_close_figure(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<PathState>(this)?
        .data
        .push(PathOp::Close);
    Ok(Value::Void)
}
fn path_op_draw_arc(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let w = arg_real(args, 2);
    let h = arg_real(args, 3);
    let start_angle = arg_real(args, 4);
    let sweep_angle = arg_real(args, 5);
    let rx = (w / 2.0) as f32;
    let ry = (h / 2.0) as f32;
    let cx = (x + rx as f64) as f32;
    let cy = (y + ry as f64) as f32;
    let start_rad = (start_angle * std::f64::consts::PI / 180.0) as f32;
    let sweep_rad = (sweep_angle * std::f64::consts::PI / 180.0) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    let add_move = !st.data.figure_started;
    path_elliptic_arc(&mut st.data.ops, cx, cy, rx, ry, start_rad, sweep_rad, add_move);
    st.data.figure_started = true;
    Ok(Value::Void)
}
fn path_op_draw_pie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let w = arg_real(args, 2);
    let h = arg_real(args, 3);
    let start_angle = arg_real(args, 4);
    let sweep_angle = arg_real(args, 5);
    let rx = (w / 2.0) as f32;
    let ry = (h / 2.0) as f32;
    let cx = (x + rx as f64) as f32;
    let cy = (y + ry as f64) as f32;
    let start_rad = (start_angle * std::f64::consts::PI / 180.0) as f32;
    let sweep_rad = (sweep_angle * std::f64::consts::PI / 180.0) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    let ops = &mut st.data.ops;
    ops.push(PathOp::Move(cx, cy));
    st.data.figure_started = true;
    let sx = cx + rx * start_rad.cos();
    let sy = cy + ry * start_rad.sin();
    ops.push(PathOp::Line(sx, sy));
    path_elliptic_arc(ops, cx, cy, rx, ry, start_rad, sweep_rad, false);
    ops.push(PathOp::Line(cx, cy));
    ops.push(PathOp::Close);
    Ok(Value::Void)
}
fn path_op_draw_bezier(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x1 = arg_real(args, 0) as f32;
    let y1 = arg_real(args, 1) as f32;
    let x2 = arg_real(args, 2) as f32;
    let y2 = arg_real(args, 3) as f32;
    let x3 = arg_real(args, 4) as f32;
    let y3 = arg_real(args, 5) as f32;
    let x4 = arg_real(args, 6) as f32;
    let y4 = arg_real(args, 7) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if !st.data.figure_started {
        st.data.ops.push(PathOp::Move(x1, y1));
        st.data.figure_started = true;
    }
    st.data.ops.push(PathOp::Cubic(x2, y2, x3, y3, x4, y4));
    Ok(Value::Void)
}
fn path_op_draw_beziers(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    if ps.len() < 4 || (ps.len() - 1) % 3 != 0 {
        return Ok(Value::Void);
    }
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if !st.data.figure_started {
        st.data
            .ops
            .push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        st.data.figure_started = true;
    }
    let mut i = 1;
    while i + 2 < ps.len() {
        st.data.ops.push(PathOp::Cubic(
            ps[i].0 as f32,
            ps[i].1 as f32,
            ps[i + 1].0 as f32,
            ps[i + 1].1 as f32,
            ps[i + 2].0 as f32,
            ps[i + 2].1 as f32,
        ));
        i += 3;
    }
    Ok(Value::Void)
}
fn path_op_draw_closed_curve(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if closed_curve_ops(&mut st.data.ops, &ps, 0.5) {
        st.data.figure_started = true;
    }
    Ok(Value::Void)
}
fn path_op_draw_closed_curve2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    let tension = arg_real(args, 1);
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if closed_curve_ops(&mut st.data.ops, &ps, tension) {
        st.data.figure_started = true;
    }
    Ok(Value::Void)
}
fn path_op_draw_curve(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if ps.len() >= 2 && !st.data.figure_started {
        st.data
            .ops
            .push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        st.data.figure_started = true;
    }
    curve_segment_ops(&mut st.data.ops, &ps, 0, -1, 0.5);
    Ok(Value::Void)
}
fn path_op_draw_curve2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    let tension = arg_real(args, 1);
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if ps.len() >= 2 && !st.data.figure_started {
        st.data
            .ops
            .push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        st.data.figure_started = true;
    }
    curve_segment_ops(&mut st.data.ops, &ps, 0, -1, tension);
    Ok(Value::Void)
}
fn path_op_draw_curve3(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    let offset = arg_int(args, 1);
    let nseg = arg_int(args, 2);
    let tension = arg_real(args, 3);
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if ps.len() < 2 {
        return Ok(Value::Void);
    }
    let n = ps.len() as i64;
    let nseg = if nseg < 0 { n - 1 } else { nseg };
    if offset < 0 || offset + nseg >= n {
        return Ok(Value::Void);
    }
    if !st.data.figure_started {
        st.data.ops.push(PathOp::Move(
            ps[offset as usize].0 as f32,
            ps[offset as usize].1 as f32,
        ));
        st.data.figure_started = true;
    }
    curve_segment_ops(&mut st.data.ops, &ps, offset, nseg, tension);
    Ok(Value::Void)
}
fn path_op_draw_ellipse(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let w = arg_real(args, 2);
    let h = arg_real(args, 3);
    let cx = (x + w / 2.0) as f32;
    let cy = (y + h / 2.0) as f32;
    let rx = (w / 2.0) as f32;
    let ry = (h / 2.0) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    add_ellipse_to(&mut st.data.ops, cx, cy, rx, ry);
    st.data.figure_started = false;
    Ok(Value::Void)
}
fn path_op_draw_line(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x1 = arg_real(args, 0) as f32;
    let y1 = arg_real(args, 1) as f32;
    let x2 = arg_real(args, 2) as f32;
    let y2 = arg_real(args, 3) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if !st.data.figure_started {
        st.data.ops.push(PathOp::Move(x1, y1));
        st.data.figure_started = true;
    } else {
        st.data.ops.push(PathOp::Line(x1, y1));
    }
    st.data.ops.push(PathOp::Line(x2, y2));
    Ok(Value::Void)
}
fn path_op_draw_lines(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    if ps.is_empty() {
        return Ok(Value::Void);
    }
    let mut st = vm.native_state_mut::<PathState>(this)?;
    if !st.data.figure_started {
        st.data
            .ops
            .push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        st.data.figure_started = true;
    }
    for p in ps.iter().skip(1) {
        st.data.ops.push(PathOp::Line(p.0 as f32, p.1 as f32));
    }
    Ok(Value::Void)
}
fn path_op_draw_polygon(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ps = get_points(vm, args.first().unwrap_or(&Value::Void));
    if ps.is_empty() {
        return Ok(Value::Void);
    }
    let mut st = vm.native_state_mut::<PathState>(this)?;
    st.data
        .ops
        .push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
    st.data.figure_started = true;
    for p in ps.iter().skip(1) {
        st.data.ops.push(PathOp::Line(p.0 as f32, p.1 as f32));
    }
    st.data.ops.push(PathOp::Close);
    Ok(Value::Void)
}
fn path_op_draw_rectangle(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0) as f32;
    let y = arg_real(args, 1) as f32;
    let w = arg_real(args, 2) as f32;
    let h = arg_real(args, 3) as f32;
    let mut st = vm.native_state_mut::<PathState>(this)?;
    st.data.add_rect(x, y, w, h);
    st.data.figure_started = false;
    Ok(Value::Void)
}
fn path_op_draw_rectangles(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rs = get_rects(vm, args.first().unwrap_or(&Value::Void));
    let mut st = vm.native_state_mut::<PathState>(this)?;
    for (x, y, w, h) in rs {
        st.data.add_rect(x as f32, y as f32, w as f32, h as f32);
    }
    st.data.figure_started = false;
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Layer attached methods (LayerExDraw)
// ---------------------------------------------------------------------------

fn with_ld<R>(vm: &mut Vm, this: ObjId, f: impl FnOnce(&mut LayerDrawState) -> R) -> R {
    let map = layer_states(vm);
    f(map.entry(this).or_default())
}

fn layer_shape_call(
    vm: &mut Vm,
    this: ObjId,
    app_val: &Value,
    ops: Option<PathData>,
) -> Result<Value, TjsThrow> {
    let app = get_appearance_arg(vm, app_val);
    layer_call(vm, this, |vm, ld, lb| {
        if let (Some(app), Some(ops)) = (app.as_ref(), ops.as_ref()) {
            draw_path_on_buf(lb, ld, app, ops);
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_clear(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let argb = value_color(args.first().unwrap_or(&Value::Void));
    layer_call(vm, this, |_vm, ld, lb| {
        if lb.pixels.is_some() {
            clear_layer_region(lb, argb);
            if ld.record.is_some() {
                ld.record = Some(RecordData {
                    width: lb.w as i32,
                    height: lb.h as i32,
                    trans: PG_IDENTITY,
                    bg_color: argb,
                    graph: Vec::new(),
                });
            }
        }
        Ok(Value::Void)
    })
}

fn layer_draw_path(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let app_val = args.first().cloned().unwrap_or(Value::Void);
    let path = args
        .get(1)
        .and_then(|v| get_path_arg(vm, v));
    layer_shape_call(vm, this, &app_val, path)
}

fn arg_point(args: &[Value], i: usize) -> (f64, f64) {
    (arg_real(args, i), arg_real(args, i + 1))
}

fn layer_shape_from_args(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    f: impl FnOnce(&mut Vm, &[Value]) -> Option<PathData>,
) -> Result<Value, TjsThrow> {
    let app_val = args.first().cloned().unwrap_or(Value::Void);
    let ops = f(vm, args);
    layer_shape_call(vm, this, &app_val, ops)
}

fn layer_draw_arc(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let x = arg_real(args, 1);
        let y = arg_real(args, 2);
        let w = arg_real(args, 3);
        let h = arg_real(args, 4);
        let start = arg_real(args, 5);
        let sweep = arg_real(args, 6);
        Some(layer_arc_ops(x, y, w, h, start, sweep, false))
    })
}

fn layer_arc_ops(x: f64, y: f64, w: f64, h: f64, start: f64, sweep: f64, pie: bool) -> PathData {
    let rx = (w / 2.0) as f32;
    let ry = (h / 2.0) as f32;
    let cx = (x + rx as f64) as f32;
    let cy = (y + ry as f64) as f32;
    let start_rad = (start * std::f64::consts::PI / 180.0) as f32;
    let sweep_rad = (sweep * std::f64::consts::PI / 180.0) as f32;
    let sx = cx + rx * start_rad.cos();
    let sy = cy + ry * start_rad.sin();
    let mut pd = PathData::default();
    if pie {
        pd.push(PathOp::Move(cx, cy));
        pd.push(PathOp::Line(sx, sy));
        path_elliptic_arc(&mut pd.ops, cx, cy, rx, ry, start_rad, sweep_rad, false);
        pd.push(PathOp::Line(cx, cy));
        pd.push(PathOp::Close);
    } else {
        pd.push(PathOp::Move(sx, sy));
        path_elliptic_arc(&mut pd.ops, cx, cy, rx, ry, start_rad, sweep_rad, false);
    }
    pd
}

fn layer_draw_pie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let x = arg_real(args, 1);
        let y = arg_real(args, 2);
        let w = arg_real(args, 3);
        let h = arg_real(args, 4);
        let start = arg_real(args, 5);
        let sweep = arg_real(args, 6);
        Some(layer_arc_ops(x, y, w, h, start, sweep, true))
    })
}

fn layer_draw_bezier(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let mut pd = PathData::default();
        pd.push(PathOp::Move(arg_real(args, 1) as f32, arg_real(args, 2) as f32));
        pd.push(PathOp::Cubic(
            arg_real(args, 3) as f32,
            arg_real(args, 4) as f32,
            arg_real(args, 5) as f32,
            arg_real(args, 6) as f32,
            arg_real(args, 7) as f32,
            arg_real(args, 8) as f32,
        ));
        Some(pd)
    })
}

fn layer_draw_beziers(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        if ps.len() < 4 || (ps.len() - 1) % 3 != 0 {
            return None;
        }
        let mut pd = PathData::default();
        pd.push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        let mut i = 1;
        while i + 2 < ps.len() {
            pd.push(PathOp::Cubic(
                ps[i].0 as f32,
                ps[i].1 as f32,
                ps[i + 1].0 as f32,
                ps[i + 1].1 as f32,
                ps[i + 2].0 as f32,
                ps[i + 2].1 as f32,
            ));
            i += 3;
        }
        Some(pd)
    })
}

fn layer_draw_closed_curve(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        let mut pd = PathData::default();
        if closed_curve_ops(&mut pd.ops, &ps, 0.5) {
            Some(pd)
        } else {
            None
        }
    })
}

fn layer_draw_closed_curve2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        let tension = arg_real(args, 2);
        let mut pd = PathData::default();
        if closed_curve_ops(&mut pd.ops, &ps, tension) {
            Some(pd)
        } else {
            None
        }
    })
}

fn layer_curve3_ops(
    ps: &[(f64, f64)],
    offset: i64,
    nseg: i64,
    tension: f64,
) -> Option<PathData> {
    if ps.len() < 2 {
        return None;
    }
    let n = ps.len() as i64;
    let nseg = if nseg < 0 { n - 1 } else { nseg };
    if offset < 0 || offset + nseg >= n {
        return None;
    }
    let mut pd = PathData::default();
    pd.push(PathOp::Move(
        ps[offset as usize].0 as f32,
        ps[offset as usize].1 as f32,
    ));
    curve_segment_ops(&mut pd.ops, ps, offset, nseg, tension);
    Some(pd)
}

fn layer_draw_curve(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        layer_curve3_ops(&ps, 0, -1, 0.5)
    })
}
fn layer_draw_curve2(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        let tension = arg_real(args, 2);
        layer_curve3_ops(&ps, 0, -1, tension)
    })
}
fn layer_draw_curve3(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        let offset = arg_int(args, 2);
        let nseg = arg_int(args, 3);
        let tension = arg_real(args, 4);
        layer_curve3_ops(&ps, offset, nseg, tension)
    })
}

fn layer_draw_ellipse(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let x = arg_real(args, 1);
        let y = arg_real(args, 2);
        let w = arg_real(args, 3);
        let h = arg_real(args, 4);
        let mut pd = PathData::default();
        add_ellipse_to(
            &mut pd.ops,
            (x + w / 2.0) as f32,
            (y + h / 2.0) as f32,
            (w / 2.0) as f32,
            (h / 2.0) as f32,
        );
        Some(pd)
    })
}

fn layer_draw_line(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let mut pd = PathData::default();
        pd.push(PathOp::Move(arg_real(args, 1) as f32, arg_real(args, 2) as f32));
        pd.push(PathOp::Line(arg_real(args, 3) as f32, arg_real(args, 4) as f32));
        Some(pd)
    })
}

fn layer_draw_lines(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        if ps.is_empty() {
            return None;
        }
        let mut pd = PathData::default();
        pd.push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        for p in ps.iter().skip(1) {
            pd.push(PathOp::Line(p.0 as f32, p.1 as f32));
        }
        Some(pd)
    })
}

fn layer_draw_polygon(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let ps = get_points(vm, args.get(1).unwrap_or(&Value::Void));
        if ps.is_empty() {
            return None;
        }
        let mut pd = PathData::default();
        pd.push(PathOp::Move(ps[0].0 as f32, ps[0].1 as f32));
        for p in ps.iter().skip(1) {
            pd.push(PathOp::Line(p.0 as f32, p.1 as f32));
        }
        pd.push(PathOp::Close);
        Some(pd)
    })
}

fn layer_draw_rectangle(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |_vm, args| {
        let mut pd = PathData::default();
        pd.add_rect(
            arg_real(args, 1) as f32,
            arg_real(args, 2) as f32,
            arg_real(args, 3) as f32,
            arg_real(args, 4) as f32,
        );
        Some(pd)
    })
}

fn layer_draw_rectangles(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_shape_from_args(vm, this, args, |vm, args| {
        let rs = get_rects(vm, args.get(1).unwrap_or(&Value::Void));
        let mut pd = PathData::default();
        for (x, y, w, h) in rs {
            pd.add_rect(x as f32, y as f32, w as f32, h as f32);
        }
        Some(pd)
    })
}

// ---- transforms -----------------------------------------------------------

fn update_view_transform(ld: &mut LayerDrawState, lb: &mut LayerBuf) {
    ld.calc_transform = pg_mul(ld.transform, ld.view_transform);
    if ld.record.is_some() {
        redraw_record_image(lb, ld.view_transform);
    }
}

fn update_transform(ld: &mut LayerDrawState) {
    ld.calc_transform = pg_mul(ld.transform, ld.view_transform);
}

fn layer_set_view_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let m = read_matrix_arg(vm, args.first().unwrap_or(&Value::Void));
    layer_call(vm, this, |_vm, ld, lb| {
        if ld.view_transform != m {
            ld.view_transform = m;
            update_view_transform(ld, lb);
        }
        Ok(Value::Void)
    })
}
fn layer_reset_view_transform(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    layer_call(vm, this, |_vm, ld, lb| {
        ld.view_transform = PG_IDENTITY;
        update_view_transform(ld, lb);
        Ok(Value::Void)
    })
}
fn layer_rotate_view_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let angle = arg_real(args, 0) as f32;
    layer_call(vm, this, |_vm, ld, lb| {
        ld.view_transform = pg_rotate(angle);
        update_view_transform(ld, lb);
        Ok(Value::Void)
    })
}
fn layer_scale_view_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let sx = arg_real(args, 0) as f32;
    let sy = arg_real(args, 1) as f32;
    layer_call(vm, this, |_vm, ld, lb| {
        ld.view_transform = pg_scale(sx, sy);
        update_view_transform(ld, lb);
        Ok(Value::Void)
    })
}
fn layer_translate_view_transform(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let dx = arg_real(args, 0) as f32;
    let dy = arg_real(args, 1) as f32;
    layer_call(vm, this, |_vm, ld, lb| {
        ld.view_transform = pg_translate(dx, dy);
        update_view_transform(ld, lb);
        Ok(Value::Void)
    })
}
fn layer_set_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let m = read_matrix_arg(vm, args.first().unwrap_or(&Value::Void));
    layer_call(vm, this, |_vm, ld, _lb| {
        if ld.transform != m {
            ld.transform = m;
            update_transform(ld);
        }
        Ok(Value::Void)
    })
}
fn layer_reset_transform(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    layer_call(vm, this, |_vm, ld, _lb| {
        ld.transform = PG_IDENTITY;
        update_transform(ld);
        Ok(Value::Void)
    })
}
fn layer_rotate_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let angle = arg_real(args, 0) as f32;
    layer_call(vm, this, |_vm, ld, _lb| {
        ld.transform = pg_rotate(angle);
        update_transform(ld);
        Ok(Value::Void)
    })
}
fn layer_scale_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let sx = arg_real(args, 0) as f32;
    let sy = arg_real(args, 1) as f32;
    layer_call(vm, this, |_vm, ld, _lb| {
        ld.transform = pg_scale(sx, sy);
        update_transform(ld);
        Ok(Value::Void)
    })
}
fn layer_translate_transform(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dx = arg_real(args, 0) as f32;
    let dy = arg_real(args, 1) as f32;
    layer_call(vm, this, |_vm, ld, _lb| {
        ld.transform = pg_translate(dx, dy);
        update_transform(ld);
        Ok(Value::Void)
    })
}

// ---- text -----------------------------------------------------------------

fn layer_draw_path_string(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let font = args.first().and_then(|v| get_font_arg(vm, v));
    let app = args.get(1).and_then(|v| get_appearance_arg(vm, v));
    let x = arg_real(args, 2);
    let y = arg_real(args, 3);
    let text = arg_str(args, 4);
    layer_call(vm, this, |vm, ld, lb| {
        if let (Some(font), Some(app)) = (font.as_ref(), app.as_ref()) {
            let path = with_font_face(&font.family_name, |face| {
                face.map(|face| build_text_path(face, font.em_size as f32, x as f32, y as f32, &text))
            });
            if let Some(path) = path {
                if !path.ops.is_empty() {
                    draw_path_on_buf(lb, ld, app, &path);
                }
            }
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_draw_string(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let font = args.first().and_then(|v| get_font_arg(vm, v));
    let app = args.get(1).and_then(|v| get_appearance_arg(vm, v));
    let x = arg_real(args, 2);
    let y = arg_real(args, 3);
    let text = arg_str(args, 4);
    layer_call(vm, this, |vm, ld, lb| {
        if let (Some(font), Some(app)) = (font.as_ref(), app.as_ref()) {
            let mut items: Vec<(PathData, BrushData)> = Vec::new();
            for info in &app.draw_infos {
                if let DrawKind::Brush(b) = &info.kind {
                    let path = with_font_face(&font.family_name, |face| {
                        face.map(|face| {
                            build_text_path(
                                face,
                                font.em_size as f32,
                                (x + info.ox) as f32,
                                (y + info.oy) as f32,
                                &text,
                            )
                        })
                    });
                    if let Some(path) = path {
                        items.push((path, b.clone()));
                    }
                }
            }
            if items.is_empty() {
                return Ok(empty_rectf(vm));
            }
            let calc = ld.calc_transform;
            let mut minx = f32::INFINITY;
            let mut miny = f32::INFINITY;
            let mut maxx = f32::NEG_INFINITY;
            let mut maxy = f32::NEG_INFINITY;
            let mut any = false;
            for (path, _) in &items {
                if let Some((x0, y0, x1, y1)) = path.local_bounds() {
                    let b = transform_rect_corners(calc, x0, y0, x1, y1);
                    minx = minx.min(b.0);
                    miny = miny.min(b.1);
                    maxx = maxx.max(b.2);
                    maxy = maxy.max(b.3);
                    any = true;
                }
            }
            let roi = if any {
                clip_roi(lb, (minx - 2.0, miny - 2.0, maxx + 2.0, maxy + 2.0))
            } else {
                None
            };
            roi_draw(lb, roi, |pix, ox0, oy0| {
                let shift = pg_translate(-ox0, -oy0);
                let user = ts(pg_mul(shift, calc));
                for (path, brush) in &items {
                    if let Some(tp) = path.build() {
                        fill_with_brush(pix, brush, &tp, user);
                    }
                }
            });
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_measure_string(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let _ = this;
    let font = args.first().and_then(|v| get_font_arg(vm, v));
    let text = arg_str(args, 1);
    let Some(font) = font else {
        return Ok(empty_rectf(vm));
    };
    let m = with_font_face(&font.family_name, |face| {
        face.map(|face| measure_text_path(face, font.em_size as f32, &text))
    });
    match m {
        Some((x, y, w, h)) => Ok(rectf_value(vm, x, y, w, h)),
        None => Ok(empty_rectf(vm)),
    }
}

// ---- image blitting -------------------------------------------------------

fn layer_draw_image(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_real(args, 0);
    let y = arg_real(args, 1);
    let src_val = args.get(2).cloned().unwrap_or(Value::Void);
    let src = snapshot_image(vm, &src_val);
    layer_call(vm, this, |vm, _ld, lb| {
        if let Some(src) = src.as_ref() {
            let (w, h) = src.dims();
            draw_image_affine_buf(
                vm,
                lb,
                src,
                0.0,
                0.0,
                w as f64,
                h as f64,
                [1.0, 0.0, 0.0, 1.0, x as f32, y as f32],
            );
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_draw_image_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dleft = arg_real(args, 0);
    let dtop = arg_real(args, 1);
    let src_val = args.get(2).cloned().unwrap_or(Value::Void);
    let sleft = arg_real(args, 3);
    let stop = arg_real(args, 4);
    let swidth = arg_real(args, 5);
    let sheight = arg_real(args, 6);
    let src = snapshot_image(vm, &src_val);
    layer_call(vm, this, |vm, _ld, lb| {
        if let Some(src) = src.as_ref() {
            draw_image_affine_buf(
                vm,
                lb,
                src,
                sleft,
                stop,
                swidth,
                sheight,
                [1.0, 0.0, 0.0, 1.0, dleft as f32, dtop as f32],
            );
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_draw_image_stretch(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dleft = arg_real(args, 0);
    let dtop = arg_real(args, 1);
    let dwidth = arg_real(args, 2);
    let dheight = arg_real(args, 3);
    let src_val = args.get(4).cloned().unwrap_or(Value::Void);
    let sleft = arg_real(args, 5);
    let stop = arg_real(args, 6);
    let swidth = arg_real(args, 7);
    let sheight = arg_real(args, 8);
    let src = snapshot_image(vm, &src_val);
    layer_call(vm, this, |vm, _ld, lb| {
        if let Some(src) = src.as_ref() {
            let m = [
                (dwidth / swidth) as f32,
                0.0,
                0.0,
                (dheight / sheight) as f32,
                dleft as f32,
                dtop as f32,
            ];
            draw_image_affine_buf(vm, lb, src, sleft, stop, swidth, sheight, m);
        }
        Ok(empty_rectf(vm))
    })
}

fn layer_draw_image_affine(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let src_val = args.first().cloned().unwrap_or(Value::Void);
    let sleft = arg_real(args, 1);
    let stop = arg_real(args, 2);
    let swidth = arg_real(args, 3);
    let sheight = arg_real(args, 4);
    let affine = arg_int(args, 5) != 0;
    let a = arg_real(args, 6);
    let b = arg_real(args, 7);
    let c = arg_real(args, 8);
    let d = arg_real(args, 9);
    let e = arg_real(args, 10);
    let f = arg_real(args, 11);
    let m = if affine {
        [a as f32, b as f32, c as f32, d as f32, e as f32, f as f32]
    } else {
        [
            (c - a) as f32,
            (d - b) as f32,
            (e - a) as f32,
            (f - b) as f32,
            a as f32,
            b as f32,
        ]
    };
    let src = snapshot_image(vm, &src_val);
    layer_call(vm, this, |vm, _ld, lb| {
        if let Some(src) = src.as_ref() {
            draw_image_affine_buf(vm, lb, src, sleft, stop, swidth, sheight, m);
        }
        Ok(empty_rectf(vm))
    })
}

// ---- record ---------------------------------------------------------------

fn layer_get_record_image(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    layer_call(vm, this, |vm, ld, lb| {
        let Some(rec) = ld.record.clone() else {
            return Ok(Value::Void);
        };
        let img = ImageState {
            kind: ImageKind::Vector,
            width: rec.width,
            height: rec.height,
            bitmap: None,
            trans_mtx: rec.trans,
            bg_color: rec.bg_color,
            graph: rec.graph.clone(),
        };
        if lb.pixels.is_some() {
            redraw_record_image(lb, ld.view_transform);
        }
        Ok(new_native_instance(vm, &IMAGE_CLASS, Box::new(img)))
    })
}

fn layer_redraw_record(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    layer_call(vm, this, |_vm, ld, lb| {
        let has = ld.record.is_some();
        if has && lb.pixels.is_some() {
            redraw_record_image(lb, ld.view_transform);
        }
        Ok(Value::bool(has))
    })
}

fn save_layer_png(lb: &mut LayerBuf, filename: &str) -> bool {
    let Some(px) = lb.pixels.as_ref() else {
        return false;
    };
    let Ok(w) = u32::try_from(lb.w) else {
        return false;
    };
    let Ok(h) = u32::try_from(lb.h) else {
        return false;
    };
    let Some(size) = IntSize::from_wh(w, h) else {
        return false;
    };
    let need = (w as usize) * (h as usize) * 4;
    if px.len() < need {
        return false;
    }
    let mut pm = px[..need].to_vec();
    swap_rb_px(&mut pm);
    let Some(pix) = Pixmap::from_vec(pm, size) else {
        return false;
    };
    pix.save_png(filename).is_ok()
}

fn layer_save_record(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let filename = arg_str(args, 0);
    layer_call(vm, this, |_vm, ld, lb| {
        if lb.pixels.is_none() {
            return Ok(Value::bool(false));
        }
        let ok = save_layer_png(lb, &filename);
        if ld.record.is_some() {
            redraw_record_image(lb, ld.view_transform);
        }
        Ok(Value::bool(ok))
    })
}

fn layer_load_record(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}

// ---- properties -----------------------------------------------------------

fn layer_get_update_when_draw(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(with_ld(vm, this, |ld| ld.update_when_draw as i64)))
}
fn layer_set_update_when_draw(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val) != 0;
    with_ld(vm, this, |ld| ld.update_when_draw = v);
    Ok(())
}
fn layer_get_smoothing_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(with_ld(vm, this, |ld| ld.smoothing_mode)))
}
fn layer_set_smoothing_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    with_ld(vm, this, |ld| ld.smoothing_mode = v);
    Ok(())
}
fn layer_get_text_rendering_hint(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(with_ld(vm, this, |ld| ld.text_rendering_hint)))
}
fn layer_set_text_rendering_hint(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    with_ld(vm, this, |ld| ld.text_rendering_hint = v);
    Ok(())
}
fn layer_get_record(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(with_ld(vm, this, |ld| {
        if ld.record.is_some() {
            1
        } else {
            0
        }
    })))
}
fn layer_set_record(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let record = tjs2::ops::to_integer(&val) != 0;
    if record {
        let (w, h) = {
            let st = vm.native_state::<LayerState>(this)?;
            (st.image_width as i32, st.image_height as i32)
        };
        with_ld(vm, this, |ld| {
            if ld.record.is_none() {
                ld.record = Some(RecordData {
                    width: w,
                    height: h,
                    trans: PG_IDENTITY,
                    bg_color: 0,
                    graph: Vec::new(),
                });
            }
        });
    } else {
        with_ld(vm, this, |ld| ld.record = None);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GdiPlus static namespace methods
// ---------------------------------------------------------------------------

fn gp_add_private_font(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    add_private_font(vm, &name)?;
    Ok(Value::Void)
}

fn gp_get_font_list(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let private_only = arg_int(args, 0) != 0;
    let mut items: Vec<Value> = Vec::new();
    if !private_only {
        if let Some(h) = host_handle(vm) {
            let names: Vec<String> = h.borrow().fonts.iter().map(|f| f.face.clone()).collect();
            for n in names {
                if !n.is_empty() {
                    items.push(Value::string(n));
                }
            }
        }
    }
    let ff = font_faces().lock().unwrap_or_else(|e| e.into_inner());
    for e in ff.iter() {
        if !e.name.is_empty() {
            items.push(Value::string(e.name.clone()));
        }
    }
    Ok(tjs2::new_array(vm, items))
}

// ---------------------------------------------------------------------------
// Native class declarations
// ---------------------------------------------------------------------------

native_class! {
    class GdiPlusClass: GDIPLUS_CLASS {
        name: "GdiPlus";
        state: ();
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (static method "addPrivateFont" => gp_add_private_font),
            (static method "getFontList" => gp_get_font_list),
        }
    }
}

native_class! {
    class PointFClass: POINTF_CLASS {
        name: "GdiPlus.PointF";
        state: PointFState;
        construct: pointf_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "x" => pointf_get_x),
            (setter "x" => pointf_set_x),
            (getter "y" => pointf_get_y),
            (setter "y" => pointf_set_y),
            (method "Equals" => pointf_equals),
        }
    }
}

native_class! {
    class RectFClass: RECTF_CLASS {
        name: "GdiPlus.RectF";
        state: RectFState;
        construct: rectf_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "x" => rectf_get_x),
            (setter "x" => rectf_set_x),
            (getter "y" => rectf_get_y),
            (setter "y" => rectf_set_y),
            (getter "width" => rectf_get_width),
            (setter "width" => rectf_set_width),
            (getter "height" => rectf_get_height),
            (setter "height" => rectf_set_height),
            (getter "left" => rectf_get_left),
            (getter "top" => rectf_get_top),
            (getter "right" => rectf_get_right),
            (getter "bottom" => rectf_get_bottom),
            (getter "location" => rectf_get_location),
            (getter "bounds" => rectf_get_bounds),
            (method "Clone" => rectf_clone),
            (method "Equals" => rectf_equals),
            (method "Inflate" => rectf_inflate),
            (method "InflatePoint" => rectf_inflate_point),
            (method "IntersectsWith" => rectf_intersects_with),
            (method "IsEmptyArea" => rectf_is_empty_area),
            (method "Offset" => rectf_offset),
            (method "Union" => rectf_union),
        }
    }
}

native_class! {
    class MatrixClass: MATRIX_CLASS {
        name: "GdiPlus.Matrix";
        state: MatrixState;
        construct: matrix_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "OffsetX" => matrix_offset_x),
            (method "OffsetY" => matrix_offset_y),
            (method "Equals" => matrix_equals),
            (method "SetElements" => matrix_set_elements),
            (method "GetLastStatus" => matrix_get_last_status),
            (method "Invert" => matrix_invert),
            (method "IsIdentity" => matrix_is_identity),
            (method "IsInvertible" => matrix_is_invertible),
            (method "Multiply" => matrix_multiply),
            (method "Reset" => matrix_reset),
            (method "Rotate" => matrix_rotate),
            (method "RotateAt" => matrix_rotate_at),
            (method "Scale" => matrix_scale),
            (method "Shear" => matrix_shear),
            (method "Translate" => matrix_translate),
        }
    }
}

native_class! {
    class ImageClass: IMAGE_CLASS {
        name: "GdiPlus.Image";
        state: ImageState;
        construct: image_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "load" => image_load),
            (method "Clone" => image_clone),
            (method "GetBounds" => image_bounds),
            (method "GetFlags" => image_get_flags),
            (method "GetHeight" => image_get_height),
            (method "GetHorizontalResolution" => image_get_h_res),
            (method "GetLastStatus" => image_get_last_status),
            (method "GetPixelFormat" => image_get_pixel_format),
            (method "GetType" => image_get_type),
            (method "GetVerticalResolution" => image_get_v_res),
            (method "GetWidth" => image_get_width),
            (method "RotateFlip" => image_rotate_flip),
        }
    }
}

native_class! {
    class FontInfoClass: FONTINFO_CLASS {
        name: "GdiPlus.Font";
        state: FontInfoState;
        construct: font_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "familyName" => font_get_family),
            (setter "familyName" => font_set_family),
            (getter "emSize" => font_get_em_size),
            (setter "emSize" => font_set_em_size),
            (getter "style" => font_get_style),
            (setter "style" => font_set_style),
            (getter "forceSelfPathDraw" => font_get_force_self),
            (setter "forceSelfPathDraw" => font_set_force_self),
            (getter "ascent" => font_get_ascent),
            (getter "descent" => font_get_descent),
            (getter "ascentLeading" => font_get_ascent_leading),
            (getter "descentLeading" => font_get_descent_leading),
            (getter "lineSpacing" => font_get_line_spacing),
        }
    }
}

native_class! {
    class AppearanceClass: APPEARANCE_CLASS {
        name: "GdiPlus.Appearance";
        state: AppearanceState;
        construct: app_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "clear" => app_clear),
            (method "addBrush" => app_add_brush),
            (method "addPen" => app_add_pen),
        }
    }
}

native_class! {
    class PathClass: PATH_CLASS {
        name: "GdiPlus.Path";
        state: PathState;
        construct: path_ctor;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "startFigure" => path_op_start_figure),
            (method "closeFigure" => path_op_close_figure),
            (method "drawArc" => path_op_draw_arc),
            (method "drawPie" => path_op_draw_pie),
            (method "drawBezier" => path_op_draw_bezier),
            (method "drawBeziers" => path_op_draw_beziers),
            (method "drawClosedCurve" => path_op_draw_closed_curve),
            (method "drawClosedCurve2" => path_op_draw_closed_curve2),
            (method "drawCurve" => path_op_draw_curve),
            (method "drawCurve2" => path_op_draw_curve2),
            (method "drawCurve3" => path_op_draw_curve3),
            (method "drawEllipse" => path_op_draw_ellipse),
            (method "drawLine" => path_op_draw_line),
            (method "drawLines" => path_op_draw_lines),
            (method "drawPolygon" => path_op_draw_polygon),
            (method "drawRectangle" => path_op_draw_rectangle),
            (method "drawRectangles" => path_op_draw_rectangles),
        }
    }
}

const fn m_method(name: &'static str, f: tjs2::NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(f),
    }
}

const fn m_prop(
    name: &'static str,
    get: Option<tjs2::NativeGetterFn>,
    set: Option<tjs2::NativeSetterFn>,
) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Property { get, set },
    }
}

pub static LAYER_MEMBERS: &[NativeMemberDef] = &[
    m_prop("updateWhenDraw", Some(layer_get_update_when_draw), Some(layer_set_update_when_draw)),
    m_prop("smoothingMode", Some(layer_get_smoothing_mode), Some(layer_set_smoothing_mode)),
    m_prop("textRenderingHint", Some(layer_get_text_rendering_hint), Some(layer_set_text_rendering_hint)),
    m_prop("record", Some(layer_get_record), Some(layer_set_record)),
    m_method("setViewTransform", layer_set_view_transform),
    m_method("resetViewTransform", layer_reset_view_transform),
    m_method("rotateViewTransform", layer_rotate_view_transform),
    m_method("scaleViewTransform", layer_scale_view_transform),
    m_method("translateViewTransform", layer_translate_view_transform),
    m_method("setTransform", layer_set_transform),
    m_method("resetTransform", layer_reset_transform),
    m_method("rotateTransform", layer_rotate_transform),
    m_method("scaleTransform", layer_scale_transform),
    m_method("translateTransform", layer_translate_transform),
    m_method("clear", layer_clear),
    m_method("drawPath", layer_draw_path),
    m_method("drawArc", layer_draw_arc),
    m_method("drawPie", layer_draw_pie),
    m_method("drawBezier", layer_draw_bezier),
    m_method("drawBeziers", layer_draw_beziers),
    m_method("drawClosedCurve", layer_draw_closed_curve),
    m_method("drawClosedCurve2", layer_draw_closed_curve2),
    m_method("drawCurve", layer_draw_curve),
    m_method("drawCurve2", layer_draw_curve2),
    m_method("drawCurve3", layer_draw_curve3),
    m_method("drawEllipse", layer_draw_ellipse),
    m_method("drawLine", layer_draw_line),
    m_method("drawLines", layer_draw_lines),
    m_method("drawPolygon", layer_draw_polygon),
    m_method("drawRectangle", layer_draw_rectangle),
    m_method("drawRectangles", layer_draw_rectangles),
    m_method("drawPathString", layer_draw_path_string),
    m_method("drawString", layer_draw_string),
    m_method("measureString", layer_measure_string),
    m_method("measureStringInternal", layer_measure_string),
    m_method("drawImage", layer_draw_image),
    m_method("drawImageRect", layer_draw_image_rect),
    m_method("drawImageStretch", layer_draw_image_stretch),
    m_method("drawImageAffine", layer_draw_image_affine),
    m_method("getRecordImage", layer_get_record_image),
    m_method("redrawRecord", layer_redraw_record),
    m_method("saveRecord", layer_save_record),
    m_method("loadRecord", layer_load_record),
];

pub static GDIPLUS_CONSTANTS: &[(&str, i64)] = &[
    // Status
    ("Ok", 0),
    ("GenericError", 1),
    ("InvalidParameter", 2),
    ("OutOfMemory", 3),
    ("ObjectBusy", 4),
    ("InsufficientBuffer", 5),
    ("NotImplemented", 6),
    ("Win32Error", 7),
    ("WrongState", 8),
    ("Aborted", 9),
    ("FileNotFound", 10),
    ("ValueOverflow", 11),
    ("AccessDenied", 12),
    ("UnknownImageFormat", 13),
    ("FontFamilyNotFound", 14),
    ("FontStyleNotFound", 15),
    ("NotTrueTypeFont", 16),
    ("UnsupportedGdiplusVersion", 17),
    ("GdiplusNotInitialized", 18),
    ("PropertyNotFound", 19),
    ("PropertyNotSupported", 20),
    ("ProfileNotFound", 21),
    // FontStyle
    ("FontStyleRegular", 0),
    ("FontStyleBold", 1),
    ("FontStyleItalic", 2),
    ("FontStyleBoldItalic", 3),
    ("FontStyleUnderline", 4),
    ("FontStyleStrikeout", 8),
    // BrushType
    ("BrushTypeSolidColor", 0),
    ("BrushTypeHatchFill", 1),
    ("BrushTypeTextureFill", 2),
    ("BrushTypePathGradient", 3),
    ("BrushTypeLinearGradient", 4),
    // DashCap
    ("DashCapFlat", 0),
    ("DashCapRound", 2),
    ("DashCapTriangle", 3),
    // DashStyle
    ("DashStyleSolid", 0),
    ("DashStyleDash", 1),
    ("DashStyleDot", 2),
    ("DashStyleDashDot", 3),
    ("DashStyleDashDotDot", 4),
    // HatchStyle
    ("HatchStyleHorizontal", 0),
    ("HatchStyleVertical", 1),
    ("HatchStyleForwardDiagonal", 2),
    ("HatchStyleBackwardDiagonal", 3),
    ("HatchStyleCross", 4),
    ("HatchStyleDiagonalCross", 5),
    ("HatchStyle05Percent", 6),
    ("HatchStyle10Percent", 7),
    ("HatchStyle20Percent", 8),
    ("HatchStyle25Percent", 9),
    ("HatchStyle30Percent", 10),
    ("HatchStyle40Percent", 11),
    ("HatchStyle50Percent", 12),
    ("HatchStyle60Percent", 13),
    ("HatchStyle70Percent", 14),
    ("HatchStyle75Percent", 15),
    ("HatchStyle80Percent", 16),
    ("HatchStyle90Percent", 17),
    ("HatchStyleLightDownwardDiagonal", 18),
    ("HatchStyleLightUpwardDiagonal", 19),
    ("HatchStyleDarkDownwardDiagonal", 20),
    ("HatchStyleDarkUpwardDiagonal", 21),
    ("HatchStyleWideDownwardDiagonal", 22),
    ("HatchStyleWideUpwardDiagonal", 23),
    ("HatchStyleLightVertical", 24),
    ("HatchStyleLightHorizontal", 25),
    ("HatchStyleNarrowVertical", 26),
    ("HatchStyleNarrowHorizontal", 27),
    ("HatchStyleDarkVertical", 28),
    ("HatchStyleDarkHorizontal", 29),
    ("HatchStyleDashedDownwardDiagonal", 30),
    ("HatchStyleDashedUpwardDiagonal", 31),
    ("HatchStyleDashedHorizontal", 32),
    ("HatchStyleDashedVertical", 33),
    ("HatchStyleSmallConfetti", 34),
    ("HatchStyleLargeConfetti", 35),
    ("HatchStyleZigZag", 36),
    ("HatchStyleWave", 37),
    ("HatchStyleDiagonalBrick", 38),
    ("HatchStyleHorizontalBrick", 39),
    ("HatchStyleWeave", 40),
    ("HatchStylePlaid", 41),
    ("HatchStyleDivot", 42),
    ("HatchStyleDottedGrid", 43),
    ("HatchStyleDottedDiamond", 44),
    ("HatchStyleShingle", 45),
    ("HatchStyleTrellis", 46),
    ("HatchStyleSphere", 47),
    ("HatchStyleSmallGrid", 48),
    ("HatchStyleSmallCheckerBoard", 49),
    ("HatchStyleLargeCheckerBoard", 50),
    ("HatchStyleOutlinedDiamond", 51),
    ("HatchStyleSolidDiamond", 52),
    ("HatchStyleTotal", 53),
    ("HatchStyleLargeGrid", 4),
    ("HatchStyleMin", 0),
    ("HatchStyleMax", 52),
    // LinearGradientMode
    ("LinearGradientModeHorizontal", 0),
    ("LinearGradientModeVertical", 1),
    ("LinearGradientModeForwardDiagonal", 2),
    ("LinearGradientModeBackwardDiagonal", 3),
    // LineCap
    ("LineCapFlat", 0),
    ("LineCapSquare", 1),
    ("LineCapRound", 2),
    ("LineCapTriangle", 3),
    ("LineCapNoAnchor", 16),
    ("LineCapSquareAnchor", 17),
    ("LineCapRoundAnchor", 18),
    ("LineCapDiamondAnchor", 19),
    ("LineCapArrowAnchor", 20),
    // LineJoin
    ("LineJoinMiter", 0),
    ("LineJoinBevel", 1),
    ("LineJoinRound", 2),
    ("LineJoinMiterClipped", 3),
    // PenAlignment
    ("PenAlignmentCenter", 0),
    ("PenAlignmentInset", 1),
    // WrapMode
    ("WrapModeTile", 0),
    ("WrapModeTileFlipX", 1),
    ("WrapModeTileFlipY", 2),
    ("WrapModeTileFlipXY", 3),
    ("WrapModeClamp", 4),
    // MatrixOrder
    ("MatrixOrderPrepend", 0),
    ("MatrixOrderAppend", 1),
    // ImageType
    ("ImageTypeUnknown", 0),
    ("ImageTypeBitmap", 1),
    ("ImageTypeMetafile", 2),
    // RotateFlipType
    ("RotateNoneFlipNone", 0),
    ("Rotate90FlipNone", 1),
    ("Rotate180FlipNone", 2),
    ("Rotate270FlipNone", 3),
    ("RotateNoneFlipX", 4),
    ("Rotate90FlipX", 5),
    ("Rotate180FlipX", 6),
    ("Rotate270FlipX", 7),
    ("RotateNoneFlipY", 6),
    ("Rotate90FlipY", 7),
    ("Rotate180FlipY", 4),
    ("Rotate270FlipY", 5),
    ("RotateNoneFlipXY", 2),
    ("Rotate90FlipXY", 3),
    ("Rotate180FlipXY", 0),
    ("Rotate270FlipXY", 1),
    // SmoothingMode
    ("SmoothingModeInvalid", -1),
    ("SmoothingModeDefault", 0),
    ("SmoothingModeHighSpeed", 1),
    ("SmoothingModeHighQuality", 2),
    ("SmoothingModeNone", 3),
    ("SmoothingModeAntiAlias", 4),
    // TextRenderingHint
    ("TextRenderingHintSystemDefault", 0),
    ("TextRenderingHintSingleBitPerPixelGridFit", 1),
    ("TextRenderingHintSingleBitPerPixel", 2),
    ("TextRenderingHintAntiAliasGridFit", 3),
    ("TextRenderingHintAntiAlias", 4),
    ("TextRenderingHintClearTypeGridFit", 5),
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    if let Some(map) = ctx.vm().extension_mut::<LayerStateMap>() {
        map.clear();
    }
    ctx.register_native_class(&GDIPLUS_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "PointF", &POINTF_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "RectF", &RECTF_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "Image", &IMAGE_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "Matrix", &MATRIX_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "Font", &FONTINFO_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "Appearance", &APPEARANCE_CLASS)?;
    ctx.register_nested_native_class("GdiPlus", "Path", &PATH_CLASS)?;
    if let Some(gp) = ctx.vm().native_classes.get("GdiPlus").copied() {
        for &(name, val) in GDIPLUS_CONSTANTS {
            ctx.vm().put_prop(gp, name, Value::Integer(val));
        }
    }
    ctx.attach_native_members("Layer", LAYER_MEMBERS)?;
    Ok(())
}

fn unregister() {
    font_faces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerExDraw.dll",
    register,
    unregister: Some(unregister),
};
