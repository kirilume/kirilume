//! Ported from `engine/common/emote/emote_geometry.h`.
//!
//! Render-method chain evaluation, Bezier patch sampling, mesh generation and
//! mesh hit testing used by the E-mote runtime.

#![allow(non_snake_case)]

use crate::math::{emote_rotate_z, emote_scale, Matrix4, Vector4};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EmoteVertex {
    /// DrawMesh NDC: (-1, -1) is the target's top-left.
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

/// One level of the render-method chain (a node's render state as seen by its
/// surfaces and children).
#[derive(Clone, Copy, Debug)]
pub struct EmoteRenderMethod {
    /// 0: no draw, 1: icon participates in mesh deformation + matrix transform,
    /// 2: icon only matrix transform, 3: layout/motion deformation (no mesh or
    /// opacity).
    pub r#type: i32,
    /// Window/common spec warp sampling: 0 = krkr reference raw bezier,
    /// 1 = per-vertex patch (leaf icon clamped, subtree extrapolated from the
    /// region border), 2 = rigid subtree offset sampled at the region centre.
    pub warpMode: u8,
    pub controlPts: [f32; 32],
    pub opa: f32,

    /// Opaque host-side stencil scope tag (`None` = no mask clipping). The
    /// geometry code never dereferences it — it only inherits it down the
    /// chain.
    pub stencil: Option<usize>,

    // basic parameters
    pub originX: f32,
    pub originY: f32,
    pub width: f32,
    pub height: f32,
    // computed parameters: lastMat = attachMat * calcMat
    pub attachMat: Matrix4,
    pub currCoordx: f32,
    pub currCoordy: f32,
    pub currCoordz: f32,
    pub currAngle: f32,
    pub currZx: f32,
    pub currZy: f32,
    pub currSx: f32,
    pub currSy: f32,
    pub currOx: f32,
    pub currOy: f32,
    pub currInheritMask: u32,
    pub transformOrder: [i32; 4],
}

impl Default for EmoteRenderMethod {
    fn default() -> Self {
        Self {
            r#type: 0,
            warpMode: 0,
            controlPts: [0.0; 32],
            opa: 1.0,
            stencil: None,
            originX: 0.0,
            originY: 0.0,
            width: 0.0,
            height: 0.0,
            attachMat: Matrix4::identity(),
            currCoordx: 0.0,
            currCoordy: 0.0,
            currCoordz: 0.0,
            currAngle: 0.0,
            currZx: 1.0,
            currZy: 1.0,
            currSx: 0.0,
            currSy: 0.0,
            currOx: 0.0,
            currOy: 0.0,
            currInheritMask: 0x20007FC,
            transformOrder: [0, 1, 2, 3],
        }
    }
}

#[inline]
fn bezier_basis4(t: f64) -> [f64; 4] {
    let mt = 1.0 - t;
    let t2 = t * t;
    let mt2 = mt * mt;
    [mt2 * mt, 3.0 * t * mt2, 3.0 * t2 * mt, t2 * t]
}

#[inline]
fn bezier_basis4_f32(t: f32) -> [f32; 4] {
    let mt = 1.0 - t;
    let t2 = t * t;
    let mt2 = mt * mt;
    [mt2 * mt, 3.0 * t * mt2, 3.0 * t2 * mt, t2 * t]
}

/// Collapse the 4x4 control points into four row coefficients with the v basis, then dot with the u basis.
#[inline]
fn bezier_rows(cp: &[f32; 32], bv: &[f64; 4]) -> ([f64; 4], [f64; 4]) {
    let mut qx = [0.0f64; 4];
    let mut qy = [0.0f64; 4];
    for r in 0..4 {
        let base = r * 8;
        let b0 = bv[0];
        let b1 = bv[1];
        let b2 = bv[2];
        let b3 = bv[3];
        qx[r] = cp[base] as f64 * b0
            + cp[base + 2] as f64 * b1
            + cp[base + 4] as f64 * b2
            + cp[base + 6] as f64 * b3;
        qy[r] = cp[base + 1] as f64 * b0
            + cp[base + 3] as f64 * b1
            + cp[base + 5] as f64 * b2
            + cp[base + 7] as f64 * b3;
    }
    (qx, qy)
}

#[inline]
fn dot4(b: &[f64; 4], q: &[f64; 4]) -> f64 {
    b[0] * q[0] + b[1] * q[1] + b[2] * q[2] + b[3] * q[3]
}

/// Evaluate a single bicubic Bezier patch at (u, v).
/// `controlPts[32]` = 16 control points x 2 floats (x, y) stored row-major.
pub fn emote_eval_bezier_surface(control_pts: &[f32; 32], u: f32, v: f32) -> (f32, f32) {
    let bu = bezier_basis4_f32(u);
    let bv = bezier_basis4_f32(v);
    let mut rx = 0.0f32;
    let mut ry = 0.0f32;
    for r in 0..4 {
        let base = r * 8;
        let qx = control_pts[base] * bv[0]
            + control_pts[base + 2] * bv[1]
            + control_pts[base + 4] * bv[2]
            + control_pts[base + 6] * bv[3];
        let qy = control_pts[base + 1] * bv[0]
            + control_pts[base + 3] * bv[1]
            + control_pts[base + 5] * bv[2]
            + control_pts[base + 7] * bv[3];
        rx += bu[r] * qx;
        ry += bu[r] * qy;
    }
    (rx, ry)
}

pub fn emote_eval_bezier_surface_d(control_pts: &[f32; 32], u: f64, v: f64) -> (f64, f64) {
    let bu = bezier_basis4(u);
    let bv = bezier_basis4(v);
    let (qx, qy) = bezier_rows(control_pts, &bv);
    (dot4(&bu, &qx), dot4(&bu, &qy))
}

/// Window-spec subtree warp: samples outside the authored region continue
/// linearly from the border instead of following the cubic polynomial.
pub fn emote_eval_bezier_surface_ext(control_pts: &[f32; 32], u: f64, v: f64) -> (f64, f64) {
    const KEPS: f64 = 1e-3;
    let cu = u.clamp(0.0, 1.0);
    let cv = v.clamp(0.0, 1.0);
    let buc = bezier_basis4(cu);
    let bvc = bezier_basis4(cv);
    let (qx, qy) = bezier_rows(control_pts, &bvc);
    let (mut px, mut py) = (dot4(&buc, &qx), dot4(&buc, &qy));
    let du = u - cu;
    if du != 0.0 {
        let at = if cu < 1.0 { cu } else { cu - KEPS };
        let ba = bezier_basis4(at);
        let bb = bezier_basis4((at + KEPS).min(1.0));
        let ax = dot4(&ba, &qx);
        let bx = dot4(&bb, &qx);
        let ay = dot4(&ba, &qy);
        let by = dot4(&bb, &qy);
        px += du * (bx - ax) / KEPS;
        py += du * (by - ay) / KEPS;
    }
    let dv = v - cv;
    if dv != 0.0 {
        // Share the u=cu basis combination along the column direction.
        let mut rx = [0.0f64; 4];
        let mut ry = [0.0f64; 4];
        for c in 0..4 {
            let mut x = 0.0f64;
            let mut y = 0.0f64;
            for r in 0..4 {
                let b = buc[r];
                let base = r * 8 + c * 2;
                x += control_pts[base] as f64 * b;
                y += control_pts[base + 1] as f64 * b;
            }
            rx[c] = x;
            ry[c] = y;
        }
        let at = if cv < 1.0 { cv } else { cv - KEPS };
        let ba = bezier_basis4(at);
        let bb = bezier_basis4((at + KEPS).min(1.0));
        let ax = dot4(&ba, &rx);
        let bx = dot4(&bb, &rx);
        let ay = dot4(&ba, &ry);
        let by = dot4(&bb, &ry);
        px += dv * (bx - ax) / KEPS;
        py += dv * (by - ay) / KEPS;
    }
    (px, py)
}

/// `inheritMask` filters the linear transform, never the node's placement.
pub fn emote_build_motion_linear(method: &EmoteRenderMethod, inherit_mask: u32) -> Matrix4 {
    let angle = if inherit_mask & 0x10 != 0 {
        method.currAngle
    } else {
        0.0
    };
    let zoom_x = if inherit_mask & 0x20 != 0 {
        method.currZx
    } else {
        1.0
    };
    let zoom_y = if inherit_mask & 0x40 != 0 {
        method.currZy
    } else {
        1.0
    };
    let slant_x = if inherit_mask & 0x80 != 0 {
        method.currSx
    } else {
        0.0
    };
    let slant_y = if inherit_mask & 0x100 != 0 {
        method.currSy
    } else {
        0.0
    };

    let mut linear = Matrix4::identity();
    for &operation in method.transformOrder.iter() {
        if operation == 1 && angle != 0.0 {
            linear = emote_rotate_z(angle).mul_mat4(&linear);
        }
        if operation == 2 && (zoom_x != 1.0 || zoom_y != 1.0) {
            linear = emote_scale(&linear, zoom_x, zoom_y, 1.0);
        }
        if operation == 3 && (slant_x != 0.0 || slant_y != 0.0) {
            let mut shear = Matrix4::identity();
            shear.set(1, 0, slant_x);
            shear.set(0, 1, slant_y);
            linear = shear.mul_mat4(&linear);
        }
    }
    linear
}

/// A point consists of its local geometry and the placements of its ancestors.
/// Each placement starts inheriting at its parent, one level later than
/// geometry. Keeping these contributions separate lets the reverse surface walk
/// preserve spacing even when the leaf opts out of its parents'
/// rotation/scale/shear.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EmoteSurfaceContribution {
    pub offset: Vector4,
    pub inheritMask: u32,
}

pub const K_EMOTE_LINEAR_INHERIT_MASK: u32 = 0x1F0;
/// C++-style name alias.
#[allow(non_upper_case_globals)]
pub const kEmoteLinearInheritMask: u32 = K_EMOTE_LINEAR_INHERIT_MASK;

#[derive(Clone, Copy, Debug)]
struct Affine2D {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}
impl Default for Affine2D {
    fn default() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Stage {
    warp: bool,
    index: i32,
    affine: Affine2D,
}

#[derive(Clone, Copy, Debug)]
struct SurfaceTransform {
    position: Vector4,
    linear: [i32; 32],
}
impl Default for SurfaceTransform {
    fn default() -> Self {
        Self {
            position: Vector4::zero(),
            linear: [-1; 32],
        }
    }
}

/// Reusable buffers for [`EmoteSurfaceEvaluator`] so building meshes for many
/// nodes does not allocate per node.
#[derive(Default)]
pub struct EmoteSurfaceScratch {
    points: Vec<EmoteSurfaceContribution>,
    transforms: Vec<SurfaceTransform>,
    models: Vec<Matrix4>,
    stages: Vec<Stage>,
}

thread_local! {
    static EVAL_SCRATCH: std::cell::RefCell<EmoteSurfaceScratch> =
        std::cell::RefCell::new(EmoteSurfaceScratch::default());
}

fn with_eval_scratch<R>(f: impl FnOnce(&mut EmoteSurfaceScratch) -> R) -> R {
    EVAL_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        f(&mut scratch)
    })
}

/// Walk every chain from the innermost surface to the player root. Bezier
/// patches consume parent-local pixel coordinates, normalized to UV with the
/// axis swap.
pub struct EmoteSurfaceEvaluator<'a> {
    renderMethod: &'a [EmoteRenderMethod],
    scratch: &'a mut EmoteSurfaceScratch,
    uniformMasks: bool,
    // Prepared per-mesh chain for the uniform-inherit case: consecutive affine
    // levels are folded into one 2D affine, with warps kept as separate stages.
    leafIdentityPatch: bool,
}

impl<'a> EmoteSurfaceEvaluator<'a> {
    fn compose_affine(outer: &Affine2D, inner: &Affine2D) -> Affine2D {
        Affine2D {
            a: outer.a * inner.a + outer.c * inner.b,
            b: outer.b * inner.a + outer.d * inner.b,
            c: outer.a * inner.c + outer.c * inner.d,
            d: outer.b * inner.c + outer.d * inner.d,
            e: outer.a * inner.e + outer.c * inner.f + outer.e,
            f: outer.b * inner.e + outer.d * inner.f + outer.f,
        }
    }
    fn is_identity_affine(m: &Affine2D) -> bool {
        m.a == 1.0 && m.b == 0.0 && m.c == 0.0 && m.d == 1.0 && m.e == 0.0 && m.f == 0.0
    }
    fn is_identity_patch(cp: &[f32; 32]) -> bool {
        for r in 0..4 {
            for c in 0..4 {
                let i = (r * 4 + c) * 2;
                if (cp[i] - c as f32 / 3.0).abs() > 1e-6
                    || (cp[i + 1] - r as f32 / 3.0).abs() > 1e-6
                {
                    return false;
                }
            }
        }
        true
    }
    fn surface_affine(&mut self, index: usize) -> Affine2D {
        let m = self.get_model(index, K_EMOTE_LINEAR_INHERIT_MASK);
        Affine2D {
            a: m.m[0],
            b: m.m[1],
            c: m.m[4],
            d: m.m[5],
            e: self.scratch.transforms[index].position.x,
            f: self.scratch.transforms[index].position.y,
        }
    }
    fn warp_is_identity(&self, index: usize) -> bool {
        let s = &self.renderMethod[index];
        if s.r#type != 1 || !Self::is_identity_patch(&s.controlPts) {
            return false;
        }
        if s.warpMode != 0 {
            return true;
        }
        if s.currOx != 0.0 || s.currOy != 0.0 {
            return false;
        }
        s.width != 0.0 && s.height != 0.0
    }
    fn build_stages(&mut self) {
        self.scratch.stages.clear();
        if self.renderMethod.is_empty() {
            return;
        }
        let leaf = self.renderMethod.len() - 1;
        let leaf_surface = &self.renderMethod[leaf];
        self.leafIdentityPatch =
            leaf_surface.r#type == 1 && Self::is_identity_patch(&leaf_surface.controlPts);
        let mut acc = self.surface_affine(leaf);
        for i in (0..leaf).rev() {
            let s = &self.renderMethod[i];
            let is_warp = s.r#type == 1 && !self.warp_is_identity(i);
            if is_warp {
                if !Self::is_identity_affine(&acc) {
                    self.scratch.stages.push(Stage {
                        warp: false,
                        index: -1,
                        affine: acc,
                    });
                }
                self.scratch.stages.push(Stage {
                    warp: true,
                    index: i as i32,
                    affine: Affine2D::default(),
                });
                acc = self.surface_affine(i);
            } else {
                let sa = self.surface_affine(i);
                acc = Self::compose_affine(&sa, &acc);
            }
        }
        if !Self::is_identity_affine(&acc) {
            self.scratch.stages.push(Stage {
                warp: false,
                index: -1,
                affine: acc,
            });
        }
    }

    fn get_model(&mut self, index: usize, mask: u32) -> Matrix4 {
        // Contributions contain only the five linear inheritance flags (4..8).
        let slot = (mask >> 4) as usize;
        if slot >= 32 {
            let surface = &self.renderMethod[index];
            return surface
                .attachMat
                .mul_mat4(&emote_build_motion_linear(surface, mask));
        }
        let cached = self.scratch.transforms[index].linear[slot];
        if cached >= 0 {
            return self.scratch.models[cached as usize];
        }
        let id = self.scratch.models.len() as i32;
        self.scratch.transforms[index].linear[slot] = id;
        let surface = &self.renderMethod[index];
        let linear = emote_build_motion_linear(surface, mask);
        let m = surface.attachMat.mul_mat4(&linear);
        self.scratch.models.push(m);
        m
    }

    /// Builds the evaluator for one chain. The chain is immutable while
    /// building one mesh; matrices and placements are cached.
    pub fn new(methods: &'a [EmoteRenderMethod], scratch: &'a mut EmoteSurfaceScratch) -> Self {
        scratch.transforms.clear();
        scratch.transforms.resize(methods.len(), SurfaceTransform::default());
        scratch.models.clear();
        scratch.models.reserve(methods.len() * 2);
        scratch.stages.clear();
        scratch.points.clear();
        scratch.points.reserve(methods.len() + 1);
        let mut uniform_masks = true;
        for i in 0..methods.len() {
            let surface = &methods[i];
            let position = surface.attachMat.mul_vec4(&Vector4::new(
                surface.currCoordx,
                surface.currCoordy,
                0.0,
                1.0,
            ));
            scratch.transforms[i].position = Vector4::new(position.x, position.y, position.z, 0.0);
            if (surface.currInheritMask & K_EMOTE_LINEAR_INHERIT_MASK)
                != K_EMOTE_LINEAR_INHERIT_MASK
            {
                uniform_masks = false;
            }
        }
        let mut ev = Self {
            renderMethod: methods,
            scratch,
            uniformMasks: uniform_masks,
            leafIdentityPatch: false,
        };
        if uniform_masks && !methods.is_empty() {
            ev.build_stages();
        }
        ev
    }

    /// General path (also dispatches to the uniform fast path when possible).
    pub fn evaluate(&mut self, u: f32, v: f32) -> (f32, f32) {
        let surface_count = self.renderMethod.len();
        if self.uniformMasks && surface_count > 0 {
            return self.evaluate_uniform(u, v);
        }
        self.scratch.points.clear();
        let mut geometry_mask: u32 = K_EMOTE_LINEAR_INHERIT_MASK;
        let mut trans = Vector4::zero();

        for i in (0..surface_count).rev() {
            let innermost = i == surface_count - 1;
            {
                let surface = &self.renderMethod[i];
                let stype = surface.r#type;
                if innermost || stype == 1 {
                    if !innermost && stype == 1 && surface.warpMode == 2 {
                        // Rigid carrier: read the patch at the region centre and
                        // translate the whole subtree by that constant offset.
                        let (bx, by) =
                            emote_eval_bezier_surface_d(&surface.controlPts, 0.5, 0.5);
                        let ddx = ((bx - 0.5) * surface.width as f64) as f32;
                        let ddy = ((by - 0.5) * surface.height as f64) as f32;
                        self.scratch.points.push(EmoteSurfaceContribution {
                            offset: Vector4::new(ddx, ddy, 0.0, 0.0),
                            inheritMask: geometry_mask,
                        });
                    } else {
                        let mut bx = u;
                        let mut by = v;
                        if stype != 3 {
                            let last_u = if innermost {
                                u
                            } else {
                                (trans.y + surface.originY) / surface.height
                            };
                            let last_v = if innermost {
                                v
                            } else {
                                (trans.x + surface.originX) / surface.width
                            };
                            if stype == 1 {
                                if surface.warpMode != 0 {
                                    let (ox, oy) = if innermost {
                                        let cu = (last_u as f64).clamp(0.0, 1.0);
                                        let cv = (last_v as f64).clamp(0.0, 1.0);
                                        emote_eval_bezier_surface_d(
                                            &surface.controlPts,
                                            cu,
                                            cv,
                                        )
                                    } else {
                                        emote_eval_bezier_surface_ext(
                                            &surface.controlPts,
                                            last_u as f64,
                                            last_v as f64,
                                        )
                                    };
                                    bx = ox as f32;
                                    by = oy as f32;
                                } else {
                                    let (tx, ty) = emote_eval_bezier_surface(
                                        &surface.controlPts,
                                        last_u,
                                        last_v,
                                    );
                                    bx = tx;
                                    by = ty;
                                }
                            } else {
                                bx = last_v;
                                by = last_u;
                            }
                            // Window-spec warp regions ignore the frame's ox/oy;
                            // only the leaf icon's own patch applies the icon offset.
                            let ignore_icon_offset = surface.warpMode != 0 && !innermost;
                            bx = bx * surface.width
                                - surface.originX
                                - if ignore_icon_offset { 0.0 } else { surface.currOx };
                            by = by * surface.height
                                - surface.originY
                                - if ignore_icon_offset { 0.0 } else { surface.currOy };
                        }
                        // A deformation adds a displacement to the existing local
                        // point; it must not turn the ancestor placements into leaf
                        // geometry.
                        self.scratch.points.push(EmoteSurfaceContribution {
                            offset: Vector4::new(bx, by, 0.0, 0.0) - trans,
                            inheritMask: geometry_mask,
                        });
                    }
                }
            }
            // Affine ancestors transform their child coordinates directly. Their
            // sprite origin/offset belongs to their own geometry, not their children.
            trans = Vector4::zero();
            let mut previous_mask: u32 = 0;
            let mut model = Matrix4::identity();
            for pi in 0..self.scratch.points.len() {
                let mask = if i == 0 || innermost {
                    K_EMOTE_LINEAR_INHERIT_MASK
                } else {
                    self.scratch.points[pi].inheritMask
                };
                if pi == 0 || mask != previous_mask {
                    model = self.get_model(i, mask);
                    previous_mask = mask;
                }
                let off = model.mul_vec4(&self.scratch.points[pi].offset);
                self.scratch.points[pi].offset = off;
                self.scratch.points[pi].inheritMask &= self.renderMethod[i].currInheritMask;
                trans += off;
            }

            let position = self.scratch.transforms[i].position;
            // Coalesce fully inherited placements; the usual affine chain keeps
            // only the geometry and one placement contribution.
            let coalesce = self
                .scratch
                .points
                .last()
                .map(|p| p.inheritMask == K_EMOTE_LINEAR_INHERIT_MASK)
                .unwrap_or(false);
            if coalesce {
                if let Some(last) = self.scratch.points.last_mut() {
                    last.offset += position;
                }
            } else {
                self.scratch.points.push(EmoteSurfaceContribution {
                    offset: position,
                    inheritMask: K_EMOTE_LINEAR_INHERIT_MASK,
                });
            }
            trans += position;
            geometry_mask &= self.renderMethod[i].currInheritMask;
        }

        (trans.x, -trans.y)
    }

    /// Fast path when no surface filters inherited linear components.
    pub fn evaluate_uniform(&self, u: f32, v: f32) -> (f32, f32) {
        let leaf_index = self.renderMethod.len() - 1;
        let leaf = &self.renderMethod[leaf_index];
        let (mut px, mut py);
        if leaf.r#type == 3 {
            px = u;
            py = v;
        } else {
            let (bx, by): (f32, f32);
            if leaf.r#type == 1 && !self.leafIdentityPatch {
                if leaf.warpMode != 0 {
                    let cu = (u as f64).clamp(0.0, 1.0);
                    let cv = (v as f64).clamp(0.0, 1.0);
                    let (ox, oy) = emote_eval_bezier_surface_d(&leaf.controlPts, cu, cv);
                    bx = ox as f32;
                    by = oy as f32;
                } else {
                    let (tx, ty) = emote_eval_bezier_surface(&leaf.controlPts, u, v);
                    bx = tx;
                    by = ty;
                }
            } else {
                bx = v;
                by = u;
            }
            px = bx * leaf.width - leaf.originX - leaf.currOx;
            py = by * leaf.height - leaf.originY - leaf.currOy;
        }
        for stage in self.scratch.stages.iter() {
            if !stage.warp {
                let m = &stage.affine;
                let nx = m.a * px + m.c * py + m.e;
                let ny = m.b * px + m.d * py + m.f;
                px = nx;
                py = ny;
                continue;
            }
            let surface = &self.renderMethod[stage.index as usize];
            if surface.warpMode == 2 {
                let (wx, wy) = emote_eval_bezier_surface_d(&surface.controlPts, 0.5, 0.5);
                px += ((wx - 0.5) * surface.width as f64) as f32;
                py += ((wy - 0.5) * surface.height as f64) as f32;
                continue;
            }
            let last_u = (py + surface.originY) / surface.height;
            let last_v = (px + surface.originX) / surface.width;
            let (tx, ty): (f32, f32);
            if surface.warpMode != 0 {
                let (ox, oy) = emote_eval_bezier_surface_ext(
                    &surface.controlPts,
                    last_u as f64,
                    last_v as f64,
                );
                tx = ox as f32;
                ty = oy as f32;
            } else {
                let (bx, by) = emote_eval_bezier_surface(&surface.controlPts, last_u, last_v);
                tx = bx;
                ty = by;
            }
            let ignore_icon_offset = surface.warpMode != 0;
            px = tx * surface.width
                - surface.originX
                - if ignore_icon_offset { 0.0 } else { surface.currOx };
            py = ty * surface.height
                - surface.originY
                - if ignore_icon_offset { 0.0 } else { surface.currOy };
        }
        (px, -py)
    }
}

pub fn emote_evaluate_surface_chain(render_method: &[EmoteRenderMethod], u: f32, v: f32) -> (f32, f32) {
    with_eval_scratch(|scratch| {
        let mut evaluator = EmoteSurfaceEvaluator::new(render_method, scratch);
        evaluator.evaluate(u, v)
    })
}

fn build_subdiv_mesh_scratch(
    render_method: &[EmoteRenderMethod],
    div_x: i32,
    div_y: i32,
    out_verts: &mut Vec<EmoteVertex>,
    out_indices: &mut Vec<u16>,
    scratch: &mut EmoteSurfaceScratch,
) {
    out_verts.clear();
    out_indices.clear();
    if div_x <= 0 || div_y <= 0 {
        return;
    }
    out_verts.reserve(((div_x + 1) * (div_y + 1)) as usize);
    let mut evaluator = EmoteSurfaceEvaluator::new(render_method, scratch);
    for gy in 0..=div_y {
        let v = gy as f32 / div_y as f32;
        for gx in 0..=div_x {
            let u = gx as f32 / div_x as f32;
            let (clip_x, clip_y) = evaluator.evaluate(u, v);
            // tessCoord in the old shader was (gl_TessCoord.y, gl_TessCoord.x) = (v, u)
            out_verts.push(EmoteVertex {
                x: clip_x,
                y: clip_y,
                u: v,
                v: u,
            });
        }
    }
    out_indices.reserve((div_x * div_y * 6) as usize);
    for gy in 0..div_y {
        for gx in 0..div_x {
            let i0 = (gy * (div_x + 1) + gx) as u16;
            let i1 = (gy * (div_x + 1) + gx + 1) as u16;
            let i2 = ((gy + 1) * (div_x + 1) + gx) as u16;
            let i3 = ((gy + 1) * (div_x + 1) + gx + 1) as u16;
            // Triangle 1: p0-p1-p2
            out_indices.push(i0);
            out_indices.push(i1);
            out_indices.push(i2);
            // Triangle 2: p1-p3-p2
            out_indices.push(i1);
            out_indices.push(i3);
            out_indices.push(i2);
        }
    }
}

/// Builds a subdivided mesh for a given icon node.
pub fn emote_build_subdiv_mesh(
    render_method: &[EmoteRenderMethod],
    div_x: i32,
    div_y: i32,
    out_verts: &mut Vec<EmoteVertex>,
    out_indices: &mut Vec<u16>,
) {
    with_eval_scratch(|scratch| {
        build_subdiv_mesh_scratch(render_method, div_x, div_y, out_verts, out_indices, scratch)
    });
}

fn build_rect_mesh_scratch(
    render_method: &[EmoteRenderMethod],
    out_verts: &mut Vec<EmoteVertex>,
    out_indices: &mut Vec<u16>,
    scratch: &mut EmoteSurfaceScratch,
) {
    out_verts.clear();
    out_indices.clear();
    let corner_uv: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    out_verts.reserve(4);
    let mut evaluator = EmoteSurfaceEvaluator::new(render_method, scratch);
    for corner in corner_uv.iter() {
        let (clip_x, clip_y) = evaluator.evaluate(corner[0], corner[1]);
        out_verts.push(EmoteVertex {
            x: clip_x,
            y: clip_y,
            u: corner[1],
            v: corner[0],
        });
    }
    out_indices.reserve(6);
    out_indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
}

/// Build simple rectangle mesh (two triangles).
pub fn emote_build_rect_mesh(
    render_method: &[EmoteRenderMethod],
    out_verts: &mut Vec<EmoteVertex>,
    out_indices: &mut Vec<u16>,
) {
    with_eval_scratch(|scratch| {
        build_rect_mesh_scratch(render_method, out_verts, out_indices, scratch)
    });
}

/// Shapes use the same UV -> Bezier -> node/parent -> projection path as icons.
pub fn emote_build_shape_mesh(
    methods: &[EmoteRenderMethod],
    shape_type: i32,
    vertices: &mut Vec<EmoteVertex>,
    indices: &mut Vec<u16>,
) {
    if shape_type != 0 && shape_type != 1 {
        let deformed = methods.iter().any(|m| m.r#type == 1);
        if deformed {
            emote_build_subdiv_mesh(methods, 8, 8, vertices, indices);
        } else {
            emote_build_rect_mesh(methods, vertices, indices);
        }
        return;
    }
    // A circle (or a one-unit point marker) becomes an ellipse under affine
    // transforms. 64 segments keep the radial approximation error below 0.13%.
    const SEGMENTS: i32 = 64;
    vertices.clear();
    indices.clear();
    with_eval_scratch(|scratch| {
        let mut evaluator = EmoteSurfaceEvaluator::new(methods, scratch);
        let (x, y) = evaluator.evaluate(0.5, 0.5);
        vertices.push(EmoteVertex {
            x,
            y,
            u: 0.5,
            v: 0.5,
        });
        for i in 0..SEGMENTS {
            let angle = i as f32 * 6.28318530718f32 / SEGMENTS as f32;
            let u = 0.5 + 0.5 * angle.sin();
            let v = 0.5 + 0.5 * angle.cos();
            let (x, y) = evaluator.evaluate(u, v);
            vertices.push(EmoteVertex { x, y, u: v, v: u });
            indices.push(0);
            indices.push((i + 1) as u16);
            indices.push(((i + 1) % SEGMENTS + 1) as u16);
        }
    });
}

/// Query the actual triangles, including rotation, reflection and mesh
/// deformation. Degenerate/non-finite triangles cannot be hit; edges are
/// included.
pub fn emote_contains_mesh(
    vertices: &[EmoteVertex],
    indices: &[u16],
    x: f32,
    y: f32,
) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let edge = |a: &EmoteVertex, b: &EmoteVertex, px: f64, py: f64| -> f64 {
        (b.x as f64 - a.x as f64) * (py - a.y as f64)
            - (b.y as f64 - a.y as f64) * (px - a.x as f64)
    };
    let xd = x as f64;
    let yd = y as f64;
    let mut i = 0usize;
    while i + 2 < indices.len() {
        let (ia, ib, ic) = (
            indices[i] as usize,
            indices[i + 1] as usize,
            indices[i + 2] as usize,
        );
        i += 3;
        if ia >= vertices.len() || ib >= vertices.len() || ic >= vertices.len() {
            continue;
        }
        let a = &vertices[ia];
        let b = &vertices[ib];
        let c = &vertices[ic];
        let area = edge(a, b, c.x as f64, c.y as f64);
        if !area.is_finite()
            || area == 0.0
            || x < a.x.min(b.x).min(c.x)
            || x > a.x.max(b.x).max(c.x)
            || y < a.y.min(b.y).min(c.y)
            || y > a.y.max(b.y).max(c.y)
        {
            continue;
        }
        let ab = edge(a, b, xd, yd);
        let bc = edge(b, c, xd, yd);
        let ca = edge(c, a, xd, yd);
        if (ab >= 0.0 && bc >= 0.0 && ca >= 0.0) || (ab <= 0.0 && bc <= 0.0 && ca <= 0.0) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_identity_patch() {
        let mut cp = [0.0f32; 32];
        for gy in 0..4 {
            for gx in 0..4 {
                cp[(gy * 4 + gx) * 2] = gx as f32 / 3.0;
                cp[(gy * 4 + gx) * 2 + 1] = gy as f32 / 3.0;
            }
        }
        // Reference convention: bu[row] weights the row index (y), bv[col]
        // weights the column index (x), so u maps to y and v maps to x.
        let (x, y) = emote_eval_bezier_surface(&cp, 0.5, 0.25);
        assert!((x - 0.25).abs() < 1e-5);
        assert!((y - 0.5).abs() < 1e-5);
        let (dx, dy) = emote_eval_bezier_surface_ext(&cp, 2.0, 0.5);
        assert!((dx - 0.5).abs() < 1e-4);
        assert!((dy - 2.0).abs() < 1e-4);
    }

    #[test]
    fn rect_mesh_and_contains() {
        let mut m = EmoteRenderMethod::default();
        m.r#type = 3;
        m.width = 100.0;
        m.height = 50.0;
        let methods = vec![m];
        let mut verts = Vec::new();
        let mut idx = Vec::new();
        emote_build_rect_mesh(&methods, &mut verts, &mut idx);
        assert_eq!(verts.len(), 4);
        assert_eq!(idx.len(), 6);
        // type 3 (layout) uses raw uv; output y is negated.
        let (x, y) = emote_evaluate_surface_chain(&methods, 0.5, 0.5);
        assert!((x - 0.5).abs() < 1e-4);
        assert!((y + 0.5).abs() < 1e-4);
        assert!(emote_contains_mesh(&verts, &idx, x, y));
        assert!(!emote_contains_mesh(&verts, &idx, 999.0, 999.0));
    }
}
