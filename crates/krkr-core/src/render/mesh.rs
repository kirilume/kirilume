//! Software triangle-mesh rasteriser shared by the E-mote and DrawDeviceD3D
//! software hosts. Geometry and texture stepping use 16.16 / 32.32 fixed
//! point; blending follows reference `SWRenderBackend::DrawMesh` semantics.

#[derive(Clone, Copy, Debug, Default)]
pub struct MeshVertex {
    /// DrawMesh NDC: (-1, -1) is the target's top-left.
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

pub struct MeshTexture<'a> {
    pub pixels: &'a [u8],
    pub width: i32,
    pub height: i32,
}

pub enum MeshTarget<'a> {
    /// Straight-alpha RGBA8 buffer (`width * height * 4` bytes).
    Rgba(&'a mut [u8]),
    /// Single-channel alpha mask buffer (`width * height` bytes).
    Mask(&'a mut [u8]),
}

pub struct MeshParams<'a> {
    pub width: i32,
    pub height: i32,
    pub opacity: f32,
    pub color_modulation: [f32; 4],
    /// Reference E-mote blend mode: 0 normal, 1/4 multiply, 3 additive
    /// alpha, 6 skip, 17/20 additive/light, 21 uniform colour.
    pub blend_mode: i32,
    pub uniform_color: Option<[f32; 4]>,
    /// Optional single-channel alpha mask; pixels with alpha < 128 are
    /// discarded (reference SW/GL stencil threshold).
    pub mask: Option<&'a [u8]>,
}

const NORMALIZED: [f32; 256] = {
    let mut t = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = i as f32 / 255.0;
        i += 1;
    }
    t
};

#[inline]
fn clampf(v: f32) -> u8 {
    if v < 0.0 {
        0
    } else if v > 255.0 {
        255
    } else {
        v as u8
    }
}

#[inline]
fn mod_channel(c: u8, m: f32) -> u8 {
    (c as f32 * m + 0.5).clamp(0.0, 255.0) as u8
}

/// Reference `SWRenderBackend::BlendPixels` for straight-alpha RGBA pixels.
#[inline]
fn blend_pixels(
    mut src: [u8; 4],
    dst: [u8; 4],
    mode: i32,
    opa: f32,
    uniform: [u8; 4],
) -> [u8; 4] {
    let mut sa = NORMALIZED[src[3] as usize] * opa;
    let da = NORMALIZED[dst[3] as usize];
    if sa <= 0.001 {
        return dst;
    }
    if (mode == 0 && sa >= 0.999)
        || (src[3] == 255
            && opa == 1.0
            && !matches!(mode, 1 | 3 | 4 | 6 | 17 | 20 | 21))
    {
        return src;
    }
    if mode == 21 {
        src = uniform;
        src[3] = (uniform[3] as f32 * opa) as u8;
        sa = NORMALIZED[src[3] as usize];
    }
    let sr = NORMALIZED[src[0] as usize];
    let sg = NORMALIZED[src[1] as usize];
    let sb = NORMALIZED[src[2] as usize];
    let dr = NORMALIZED[dst[0] as usize];
    let dg = NORMALIZED[dst[1] as usize];
    let db = NORMALIZED[dst[2] as usize];
    let (out_r, out_g, out_b, out_a) = match mode {
        1 | 4 => (sr * dr + dr, sg * dg + dg, sb * db + db, da),
        3 => (
            sr * sa + dr * (1.0 - sa),
            sg * sa + dg * (1.0 - sa),
            sb * sa + db * (1.0 - sa),
            if sa > da { sa } else { da },
        ),
        6 => return dst,
        17 | 20 => (
            (dr + sr * sa).min(1.0),
            (dg + sg * sa).min(1.0),
            (db + sb * sa).min(1.0),
            (da + sa).min(1.0),
        ),
        _ => {
            let outa = sa + da * (1.0 - sa);
            let (r, g, b) = if outa > 0.001 {
                let mut r = sr * sa + dr * da * (1.0 - sa);
                let mut g = sg * sa + dg * da * (1.0 - sa);
                let mut b = sb * sa + db * da * (1.0 - sa);
                if outa != 1.0 {
                    r /= outa;
                    g /= outa;
                    b /= outa;
                }
                (r, g, b)
            } else {
                (sr, sg, sb)
            };
            (r, g, b, sa + da)
        }
    };
    [
        clampf(out_r * 255.0),
        clampf(out_g * 255.0),
        clampf(out_b * 255.0),
        clampf(out_a * 255.0),
    ]
}

/// Alpha-channel result of `BlendPixels` for single-channel mask targets.
#[inline]
fn blend_mask_alpha(
    mut src: [u8; 4],
    dst_a: u8,
    mode: i32,
    opa: f32,
    uniform: [u8; 4],
) -> u8 {
    let mut sa = NORMALIZED[src[3] as usize] * opa;
    let da = NORMALIZED[dst_a as usize];
    if sa <= 0.001 {
        return dst_a;
    }
    if (mode == 0 && sa >= 0.999)
        || (src[3] == 255
            && opa == 1.0
            && !matches!(mode, 1 | 3 | 4 | 6 | 17 | 20 | 21))
    {
        return src[3];
    }
    if mode == 21 {
        src = uniform;
        src[3] = (uniform[3] as f32 * opa) as u8;
        sa = NORMALIZED[src[3] as usize];
    }
    let out_a = match mode {
        1 | 4 => da,
        3 => {
            if sa > da {
                sa
            } else {
                da
            }
        }
        6 => return dst_a,
        17 | 20 => (da + sa).min(1.0),
        _ => (sa + da).min(1.0),
    };
    clampf(out_a * 255.0)
}

#[inline(always)]
fn ceil_div_i64(a: i64, b: i64) -> i64 {
    if a >= 0 {
        (a + b - 1) / b
    } else {
        a / b
    }
}

#[inline(always)]
fn floor_div_i64(a: i64, b: i64) -> i64 {
    if a >= 0 {
        a / b
    } else {
        -((-a + b - 1) / b)
    }
}

/// Restrict `xl..=xr` to pixels where `f0 + slope * (px - x0) >= 0`.
#[inline(always)]
fn clip_edge_span(xl: &mut i64, xr: &mut i64, f0: i64, slope: i64, x0: i64) -> bool {
    if slope > 0 {
        let need = ceil_div_i64(-f0, slope);
        let bound = x0 + need;
        if bound > *xl {
            *xl = bound;
        }
    } else if slope < 0 {
        let max_dx = floor_div_i64(f0, -slope);
        let bound = x0 + max_dx;
        if bound < *xr {
            *xr = bound;
        }
    } else if f0 < 0 {
        return false;
    }
    *xl <= *xr
}

#[inline(always)]
fn shade_pixel(
    pixels: &[u8],
    tex_idx: usize,
    modulated: bool,
    modc: [f32; 4],
) -> [u8; 4] {
    let ti = tex_idx * 4;
    let mut src = [pixels[ti], pixels[ti + 1], pixels[ti + 2], pixels[ti + 3]];
    if modulated {
        src[0] = mod_channel(src[0], modc[0]);
        src[1] = mod_channel(src[1], modc[1]);
        src[2] = mod_channel(src[2], modc[2]);
        src[3] = mod_channel(src[3], modc[3]);
    }
    src
}

#[inline(always)]
fn sample_nearest(t: i64, tex_n: i32) -> usize {
    (t >> 32).clamp(0, (tex_n - 1) as i64) as usize
}

const FIXED_COORD_LIMIT: f32 = 8000.0;

#[allow(clippy::too_many_arguments)]
pub fn draw_mesh(
    target: &mut MeshTarget<'_>,
    texture: &MeshTexture<'_>,
    vertices: &[MeshVertex],
    indices: &[u16],
    params: &MeshParams<'_>,
) {
    let w = params.width;
    let h = params.height;
    if w <= 0 || h <= 0 || vertices.is_empty() || indices.len() < 3 || params.blend_mode == 6 {
        return;
    }
    let tw = texture.width;
    let th = texture.height;
    if tw <= 0 || th <= 0 {
        return;
    }
    let pixels = texture.pixels;
    if pixels.len() < (tw as usize) * (th as usize) * 4 {
        return;
    }
    let uniform = match params.uniform_color {
        Some(c) => [
            (c[0] * 255.0).clamp(0.0, 255.0) as u8,
            (c[1] * 255.0).clamp(0.0, 255.0) as u8,
            (c[2] * 255.0).clamp(0.0, 255.0) as u8,
            (c[3] * 255.0).clamp(0.0, 255.0) as u8,
        ],
        None => [0, 0, 0, 0],
    };
    let modc = params.color_modulation;
    let modulated = modc[0] != 1.0 || modc[1] != 1.0 || modc[2] != 1.0 || modc[3] != 1.0;
    match target {
        MeshTarget::Rgba(buf) => rasterize::<false>(
            &mut **buf, w, h, pixels, tw, th, vertices, indices, params.opacity,
            params.blend_mode, uniform, params.mask, modulated, modc,
        ),
        MeshTarget::Mask(buf) => rasterize::<true>(
            &mut **buf, w, h, pixels, tw, th, vertices, indices, params.opacity,
            params.blend_mode, uniform, params.mask, modulated, modc,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize<const MASK_TARGET: bool>(
    buf: &mut [u8],
    w: i32,
    h: i32,
    pixels: &[u8],
    tw: i32,
    th: i32,
    vertices: &[MeshVertex],
    indices: &[u16],
    opacity: f32,
    blend_mode: i32,
    uniform: [u8; 4],
    mask: Option<&[u8]>,
    modulated: bool,
    modc: [f32; 4],
) {
    let wf = w as f32;
    let hf = h as f32;
    let w_us = w as usize;
    let tex_w = tw as usize;
    let tex_w_m1 = (tw - 1) as f64;
    let tex_h_m1 = (th - 1) as f64;
    let vertex_count = vertices.len();
    let mut ii = 0usize;
    while ii + 2 < indices.len() {
        let i0 = indices[ii] as usize;
        let i1 = indices[ii + 1] as usize;
        let i2 = indices[ii + 2] as usize;
        ii += 3;
        if i0 >= vertex_count || i1 >= vertex_count || i2 >= vertex_count {
            continue;
        }
        let va = vertices[i0];
        let vb = vertices[i1];
        let vc = vertices[i2];
        let x0f = (va.x + 1.0) * 0.5 * wf;
        let y0f = (va.y + 1.0) * 0.5 * hf;
        let x1f = (vb.x + 1.0) * 0.5 * wf;
        let y1f = (vb.y + 1.0) * 0.5 * hf;
        let x2f = (vc.x + 1.0) * 0.5 * wf;
        let y2f = (vc.y + 1.0) * 0.5 * hf;
        if !(x0f.is_finite()
            && y0f.is_finite()
            && x1f.is_finite()
            && y1f.is_finite()
            && x2f.is_finite()
            && y2f.is_finite())
        {
            continue;
        }
        if x0f.abs() > FIXED_COORD_LIMIT
            || y0f.abs() > FIXED_COORD_LIMIT
            || x1f.abs() > FIXED_COORD_LIMIT
            || y1f.abs() > FIXED_COORD_LIMIT
            || x2f.abs() > FIXED_COORD_LIMIT
            || y2f.abs() > FIXED_COORD_LIMIT
        {
            rasterize_tri_float::<MASK_TARGET>(
                buf, w, h, w_us, pixels, tex_w, tw, th, tex_w_m1, tex_h_m1, va, vb, vc,
                (x0f, y0f, x1f, y1f, x2f, y2f), opacity, blend_mode, uniform, mask, modulated,
                modc,
            );
            continue;
        }
        let min_x = x0f.min(x1f).min(x2f);
        let max_x = x0f.max(x1f).max(x2f);
        let min_y = y0f.min(y1f).min(y2f);
        let max_y = y0f.max(y1f).max(y2f);
        let bx0 = min_x.max(0.0) as i32;
        let bx1 = max_x.min((w - 1) as f32) as i32;
        let by0 = min_y.max(0.0) as i32;
        let by1 = max_y.min((h - 1) as f32) as i32;
        if bx0 > bx1 || by0 > by1 {
            continue;
        }
        let afx = (x0f as f64 * 65536.0).round() as i64;
        let afy = (y0f as f64 * 65536.0).round() as i64;
        let bfx = (x1f as f64 * 65536.0).round() as i64;
        let bfy = (y1f as f64 * 65536.0).round() as i64;
        let cfx = (x2f as f64 * 65536.0).round() as i64;
        let cfy = (y2f as f64 * 65536.0).round() as i64;
        let a01 = afy - bfy;
        let b01 = bfx - afx;
        let c01 = afx * bfy - bfx * afy;
        let a12 = bfy - cfy;
        let b12 = cfx - bfx;
        let c12 = bfx * cfy - cfx * bfy;
        let a20 = cfy - afy;
        let b20 = afx - cfx;
        let c20 = cfx * afy - afx * cfy;
        let area = a12 * afx + b12 * afy + c12;
        let area_abs = if area > 0 { area } else { -area };
        if area_abs < 4295 {
            continue;
        }
        let s = if area > 0 { 1i64 } else { -1i64 };
        let a01 = a01 * s;
        let b01 = b01 * s;
        let c01 = c01 * s;
        let a12 = a12 * s;
        let b12 = b12 * s;
        let c12 = c12 * s;
        let a20 = a20 * s;
        let b20 = b20 * s;
        let c20 = c20 * s;
        let sx01 = a01 << 16;
        let sy01 = b01 << 16;
        let sx12 = a12 << 16;
        let sy12 = b12 << 16;
        let sx20 = a20 << 16;
        let sy20 = b20 << 16;
        let bx0_i = bx0 as i64;
        let wx0 = bx0_i << 16;
        let wy0 = (by0 as i64) << 16;
        let mut e01 = a01 * wx0 + b01 * wy0 + c01;
        let mut e12 = a12 * wx0 + b12 * wy0 + c12;
        let mut e20 = a20 * wx0 + b20 * wy0 + c20;
        let inv_area = 1.0 / area_abs as f64;
        let u0 = va.u as f64;
        let u1 = vb.u as f64;
        let u2 = vc.u as f64;
        let v0 = va.v as f64;
        let v1 = vb.v as f64;
        let v2 = vc.v as f64;
        let du_dx = (sx12 as f64 * u0 + sx20 as f64 * u1 + sx01 as f64 * u2) * inv_area;
        let dv_dx = (sx12 as f64 * v0 + sx20 as f64 * v1 + sx01 as f64 * v2) * inv_area;
        let dtx = (du_dx * tex_w_m1 * 4294967296.0).round() as i64;
        let dty = (dv_dx * tex_h_m1 * 4294967296.0).round() as i64;
        for py in by0..=by1 {
            let mut xl = bx0_i;
            let mut xr = bx1 as i64;
            if clip_edge_span(&mut xl, &mut xr, e01, sx01, bx0_i)
                && clip_edge_span(&mut xl, &mut xr, e12, sx12, bx0_i)
                && clip_edge_span(&mut xl, &mut xr, e20, sx20, bx0_i)
            {
                let dx = xl - bx0_i;
                let e01s = e01 + sx01 * dx;
                let e12s = e12 + sx12 * dx;
                let e20s = e20 + sx20 * dx;
                let u_s = (e12s as f64 * u0 + e20s as f64 * u1 + e01s as f64 * u2) * inv_area;
                let v_s = (e12s as f64 * v0 + e20s as f64 * v1 + e01s as f64 * v2) * inv_area;
                let mut tx = ((u_s * tex_w_m1 + 0.5) * 4294967296.0).round() as i64;
                let mut ty = ((v_s * tex_h_m1 + 0.5) * 4294967296.0).round() as i64;
                let first = xl as usize;
                let last = xr as usize;
                let row_px = py as usize * w_us;
                let (row_off, row_len) = if MASK_TARGET {
                    (row_px, w_us)
                } else {
                    (row_px * 4, w_us * 4)
                };
                let mask_row = mask.and_then(|m| m.get(row_px..row_px + w_us));
                if let Some(row) = buf.get_mut(row_off..row_off + row_len) {
                    for px in first..=last {
                        let cur_tx = tx;
                        let cur_ty = ty;
                        tx = tx.wrapping_add(dtx);
                        ty = ty.wrapping_add(dty);
                        if let Some(mr) = mask_row {
                            if mr[px] < 128 {
                                continue;
                            }
                        }
                        let ix = sample_nearest(cur_tx, tw);
                        let iy = sample_nearest(cur_ty, th);
                        let src = shade_pixel(pixels, iy * tex_w + ix, modulated, modc);
                        if src[3] == 0 {
                            continue;
                        }
                        if MASK_TARGET {
                            row[px] =
                                blend_mask_alpha(src, row[px], blend_mode, opacity, uniform);
                        } else {
                            let base = px * 4;
                            let dst = [row[base], row[base + 1], row[base + 2], row[base + 3]];
                            let out = blend_pixels(src, dst, blend_mode, opacity, uniform);
                            row[base..base + 4].copy_from_slice(&out);
                        }
                    }
                }
            }
            e01 += sy01;
            e12 += sy12;
            e20 += sy20;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_quad() -> ([MeshVertex; 4], [u16; 6]) {
        (
            [
                MeshVertex { x: -1.0, y: -1.0, u: 0.0, v: 0.0 },
                MeshVertex { x: 1.0, y: -1.0, u: 1.0, v: 0.0 },
                MeshVertex { x: 1.0, y: 1.0, u: 1.0, v: 1.0 },
                MeshVertex { x: -1.0, y: 1.0, u: 0.0, v: 1.0 },
            ],
            [0, 1, 2, 2, 3, 0],
        )
    }

    fn base_params<'a>(w: i32, h: i32) -> MeshParams<'a> {
        MeshParams {
            width: w,
            height: h,
            opacity: 1.0,
            color_modulation: [1.0; 4],
            blend_mode: 0,
            uniform_color: None,
            mask: None,
        }
    }

    #[test]
    fn textured_quad_nearest_sampling() {
        let mut out = vec![0u8; 4 * 4 * 4];
        let tex_pixels = vec![
            255, 0, 0, 255, // top-left red
            0, 255, 0, 255, // top-right green
            0, 0, 255, 255, // bottom-left blue
            255, 255, 255, 255, // bottom-right white
        ];
        let tex = MeshTexture {
            pixels: &tex_pixels,
            width: 2,
            height: 2,
        };
        let (verts, idx) = full_quad();
        let params = base_params(4, 4);
        let mut target = MeshTarget::Rgba(&mut out);
        draw_mesh(&mut target, &tex, &verts, &idx, &params);
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 4 + x) * 4;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        assert_eq!(px(0, 0), [255, 0, 0, 255]);
        assert_eq!(px(3, 0), [0, 255, 0, 255]);
        assert_eq!(px(0, 3), [0, 0, 255, 255]);
        assert_eq!(px(3, 3), [255, 255, 255, 255]);
    }

    #[test]
    fn mask_threshold_and_mask_target() {
        let mut mask = vec![0u8; 4 * 4];
        mask[1 * 4 + 1] = 200;
        mask[2 * 4 + 2] = 100;
        let mut out = vec![0u8; 4 * 4 * 4];
        let tex_pixels = vec![255, 255, 255, 255];
        let tex = MeshTexture {
            pixels: &tex_pixels,
            width: 1,
            height: 1,
        };
        let (verts, idx) = full_quad();
        let mut params = base_params(4, 4);
        params.mask = Some(&mask);
        let mut target = MeshTarget::Rgba(&mut out);
        draw_mesh(&mut target, &tex, &verts, &idx, &params);
        let alpha = |x: usize, y: usize| out[(y * 4 + x) * 4 + 3];
        assert_eq!(alpha(1, 1), 255);
        assert_eq!(alpha(2, 2), 0);
        assert_eq!(alpha(0, 0), 0);

        let mut dst_mask = vec![0u8; 4 * 4];
        let mut params = base_params(4, 4);
        params.mask = None;
        let mut target = MeshTarget::Mask(&mut dst_mask);
        draw_mesh(&mut target, &tex, &verts, &idx, &params);
        assert!(dst_mask.iter().all(|&v| v == 255));
    }
}

/// Slow f64 fallback for triangles with vertices far outside the canvas
/// (avoids fixed-point overflow); matches the same edge/sampling rules.
#[allow(clippy::too_many_arguments)]
fn rasterize_tri_float<const MASK_TARGET: bool>(
    buf: &mut [u8],
    w: i32,
    h: i32,
    w_us: usize,
    pixels: &[u8],
    tex_w: usize,
    tw: i32,
    th: i32,
    tex_w_m1: f64,
    tex_h_m1: f64,
    va: MeshVertex,
    vb: MeshVertex,
    vc: MeshVertex,
    xy: (f32, f32, f32, f32, f32, f32),
    opacity: f32,
    blend_mode: i32,
    uniform: [u8; 4],
    mask: Option<&[u8]>,
    modulated: bool,
    modc: [f32; 4],
) {
    let (x0f, y0f, x1f, y1f, x2f, y2f) = xy;
    let bx0 = x0f.min(x1f).min(x2f).max(0.0) as i32;
    let bx1 = x0f.max(x1f).max(x2f).min((w - 1) as f32) as i32;
    let by0 = y0f.min(y1f).min(y2f).max(0.0) as i32;
    let by1 = y0f.max(y1f).max(y2f).min((h - 1) as f32) as i32;
    if bx0 > bx1 || by0 > by1 {
        return;
    }
    let (ax, ay) = (x0f as f64, y0f as f64);
    let (bx, by) = (x1f as f64, y1f as f64);
    let (cx, cy) = (x2f as f64, y2f as f64);
    let a01 = ay - by;
    let b01 = bx - ax;
    let c01 = ax * by - bx * ay;
    let a12 = by - cy;
    let b12 = cx - bx;
    let c12 = bx * cy - cx * by;
    let a20 = cy - ay;
    let b20 = ax - cx;
    let c20 = cx * ay - ax * cy;
    let area = a12 * ax + b12 * ay + c12;
    if area.abs() < 1e-6 {
        return;
    }
    let s = if area > 0.0 { 1.0 } else { -1.0 };
    let inv_area = 1.0 / (area * s);
    for py in by0..=by1 {
        let y = py as f64;
        for px in bx0..=bx1 {
            let x = px as f64;
            let f01 = (a01 * x + b01 * y + c01) * s;
            let f12 = (a12 * x + b12 * y + c12) * s;
            let f20 = (a20 * x + b20 * y + c20) * s;
            if f01 < 0.0 || f12 < 0.0 || f20 < 0.0 {
                continue;
            }
            let u = (f12 * va.u as f64 + f20 * vb.u as f64 + f01 * vc.u as f64) * inv_area;
            let v = (f12 * va.v as f64 + f20 * vb.v as f64 + f01 * vc.v as f64) * inv_area;
            let tx = (u * tex_w_m1 + 0.5) as i64;
            let ty = (v * tex_h_m1 + 0.5) as i64;
            let ix = tx.clamp(0, (tw - 1) as i64) as usize;
            let iy = ty.clamp(0, (th - 1) as i64) as usize;
            let row_px = py as usize * w_us;
            if let Some(m) = mask {
                match m.get(row_px + px as usize) {
                    Some(&a) if a >= 128 => {}
                    _ => continue,
                }
            }
            let src = shade_pixel(pixels, iy * tex_w + ix, modulated, modc);
            if src[3] == 0 {
                continue;
            }
            if MASK_TARGET {
                let idx = row_px + px as usize;
                if let Some(slot) = buf.get_mut(idx) {
                    *slot = blend_mask_alpha(src, *slot, blend_mode, opacity, uniform);
                }
            } else {
                let base = (row_px + px as usize) * 4;
                if base + 4 <= buf.len() {
                    let dst = [buf[base], buf[base + 1], buf[base + 2], buf[base + 3]];
                    let out = blend_pixels(src, dst, blend_mode, opacity, uniform);
                    buf[base..base + 4].copy_from_slice(&out);
                }
            }
        }
    }
}
