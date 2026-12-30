//! Software rendering helpers: blending modes, stretch/affine blitting and text
//! rasterisation. All surfaces are straight-alpha RGBA8 (row-major, 4 bytes per
//! pixel), matching the layer pixel buffers.

#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_present;
pub mod layer_blend;
pub mod mesh;
pub mod simd;
pub mod transitions;
pub mod wgpu_ctx;
pub mod wgpu_layers;

use crate::media::font::Font;

#[inline]
fn clampi(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

/// Blend function for one colour channel (Photoshop-style operation modes).
#[inline]
fn ps_blend(d: f64, s: f64, mode: i64) -> f64 {
    match mode {
        14 => d + s,
        15 => d - s,
        16 => d * s / 255.0,
        17 => 255.0 - (255.0 - d) * (255.0 - s) / 255.0,
        18 => {
            if d < 128.0 {
                2.0 * d * s / 255.0
            } else {
                255.0 - 2.0 * (255.0 - d) * (255.0 - s) / 255.0
            }
        }
        19 => {
            if s < 128.0 {
                2.0 * d * s / 255.0
            } else {
                255.0 - 2.0 * (255.0 - d) * (255.0 - s) / 255.0
            }
        }
        20 => {
            let dd = d / 255.0;
            let ss = s / 255.0;
            let r = if ss <= 0.5 {
                dd - (1.0 - 2.0 * ss) * dd * (1.0 - dd)
            } else {
                dd + (2.0 * ss - 1.0)
                    * (if dd <= 0.25 {
                        ((16.0 * dd - 12.0) * dd + 4.0) * dd
                    } else {
                        dd.sqrt()
                    } - dd)
            };
            r * 255.0
        }
        21 => {
            if d <= 0.0 {
                0.0
            } else if s >= 255.0 {
                255.0
            } else {
                (d * 255.0 / (255.0 - s)).min(255.0)
            }
        }
        22 => {
            if s <= 0.0 {
                d
            } else {
                let a = d * s / 255.0;
                (d + a * a / 255.0).min(255.0)
            }
        }
        23 => {
            if d >= 255.0 {
                255.0
            } else if s <= 0.0 {
                0.0
            } else {
                (255.0 - ((255.0 - d) * 255.0 / s).min(255.0)).max(0.0)
            }
        }
        24 => d.max(s),
        25 => d.min(s),
        26 => (d - s).abs(),
        27 => {
            if d < s {
                (d + s) / 2.0
            } else {
                d - s
            }
        }
        28 => d + s - 2.0 * d * s / 255.0,
        _ => s,
    }
}

#[inline]
fn legacy_blend(d: f64, s: f64, mode: i64) -> f64 {
    match mode {
        3 => d + s,
        4 => d - s,
        5 => d * s / 255.0,
        8 => 255.0 - d * (255.0 - s) / 255.0,
        9 => d.min(s),
        10 => d.max(s),
        11 => 255.0 - (255.0 - d) * (255.0 - s) / 255.0,
        _ => s,
    }
}

#[inline]
fn sat_add_u8(a: u32, b: u32) -> u8 {
    (a + b).min(255) as u8
}

/// Additive-alpha blend (`bmAddAlpha`): a premultiplied source onto a
/// destination (packed-byte arithmetic matching TVPGL's `premulalpha_blend_n_a`).
#[inline]
pub fn blend_add_alpha_over(dst: &mut [u8], src: [u8; 4], opacity: u32) {
    let op = opacity.min(255) as u32;
    let (sr, sg, sb, sa) = if op == 255 {
        (src[0] as u32, src[1] as u32, src[2] as u32, src[3] as u32)
    } else {
        (
            (src[0] as u32 * op) >> 8,
            (src[1] as u32 * op) >> 8,
            (src[2] as u32 * op) >> 8,
            (src[3] as u32 * op) >> 8,
        )
    };
    let sopa = 255 - sa;
    dst[0] = sat_add_u8((dst[0] as u32 * sopa) >> 8, sr);
    dst[1] = sat_add_u8((dst[1] as u32 * sopa) >> 8, sg);
    dst[2] = sat_add_u8((dst[2] as u32 * sopa) >> 8, sb);
    dst[3] = sat_add_u8((dst[3] as u32 * sopa) >> 8, sa);
}

/// Alpha blend a straight-alpha source onto a premultiplied ("additive
/// alpha") destination (`bmAlphaOnAddAlpha` / TVPGL `alpha_blend_a`).
#[inline]
pub fn blend_alpha_on_add_alpha(dst: &mut [u8], src: [u8; 4], opacity: u32) {
    let op = opacity.min(255) as u32;
    let sa = if op == 255 {
        src[3] as u32
    } else {
        (src[3] as u32 * op) >> 8
    };
    let sr = (src[0] as u32 * sa) >> 8;
    let sg = (src[1] as u32 * sa) >> 8;
    let sb = (src[2] as u32 * sa) >> 8;
    let sopa = 255 - sa;
    let da = dst[3] as u32;
    let mut nda = da + sa - ((da * sa) >> 8);
    nda -= nda >> 8;
    dst[0] = sat_add_u8((dst[0] as u32 * sopa) >> 8, sr);
    dst[1] = sat_add_u8((dst[1] as u32 * sopa) >> 8, sg);
    dst[2] = sat_add_u8((dst[2] as u32 * sopa) >> 8, sb);
    dst[3] = nda.min(255) as u8;
}

/// Additive-alpha blend of a premultiplied source onto a premultiplied
/// destination (`bmAddAlphaOnAddAlpha` / TVPGL `premulalpha_blend_a_a`).
#[inline]
pub fn blend_add_alpha_on_add_alpha(dst: &mut [u8], src: [u8; 4], opacity: u32) {
    let op = opacity.min(255) as u32;
    let (sr, sg, sb, sa) = if op == 255 {
        (src[0] as u32, src[1] as u32, src[2] as u32, src[3] as u32)
    } else {
        (
            (src[0] as u32 * op) >> 8,
            (src[1] as u32 * op) >> 8,
            (src[2] as u32 * op) >> 8,
            (src[3] as u32 * op) >> 8,
        )
    };
    let sopa = 255 - sa;
    let da = dst[3] as u32;
    let mut nda = da + sa - ((da * sa) >> 8);
    nda -= nda >> 8;
    dst[0] = sat_add_u8((dst[0] as u32 * sopa) >> 8, sr);
    dst[1] = sat_add_u8((dst[1] as u32 * sopa) >> 8, sg);
    dst[2] = sat_add_u8((dst[2] as u32 * sopa) >> 8, sb);
    dst[3] = nda.min(255) as u8;
}

/// Copy an image as opaque onto a premultiplied destination
/// (`bmCopyOnAddAlpha`): source alpha is ignored; opacity becomes the alpha.
#[inline]
pub fn blend_copy_on_add_alpha(dst: &mut [u8], src_rgb: [u8; 3], opacity: u32) {
    let sa = opacity.min(255) as u32;
    let sr = (src_rgb[0] as u32 * sa) >> 8;
    let sg = (src_rgb[1] as u32 * sa) >> 8;
    let sb = (src_rgb[2] as u32 * sa) >> 8;
    let sopa = 255 - sa;
    let da = dst[3] as u32;
    let mut nda = da + sa - ((da * sa) >> 8);
    nda -= nda >> 8;
    dst[0] = sat_add_u8((dst[0] as u32 * sopa) >> 8, sr);
    dst[1] = sat_add_u8((dst[1] as u32 * sopa) >> 8, sg);
    dst[2] = sat_add_u8((dst[2] as u32 * sopa) >> 8, sb);
    dst[3] = nda.min(255) as u8;
}

/// Blend one straight-alpha RGBA pixel `src` into `dst`.
///
/// `mode` follows `tTVPLayerType` / `tTVPBlendOperationMode`:
/// 0 binder, 1 opaque, 2 alpha, 3 add, 4 sub, 5 mul, 8 dodge, 9 darken,
/// 10 lighten, 11 screen, 12 add-alpha, 13..=28 Photoshop modes.
#[inline]
pub fn blend_pixel(dst: &mut [u8], src: [u8; 4], opacity: u32, mode: i64) {
    let op = opacity.min(255) as u32;
    if mode == 0 {
        return;
    }
    if mode == 12 {
        // ltAddAlpha source images are stored in premultiplied form.
        blend_add_alpha_over(dst, src, opacity);
        return;
    }
    if mode == 1 {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = op as u8;
        return;
    }
    let sa = ((src[3] as u32 * op + 127) / 255) as f64;
    if sa <= 0.0 {
        return;
    }
    let da = dst[3] as f64;
    let sr = src[0] as f64;
    let sg = src[1] as f64;
    let sb = src[2] as f64;
    let dr = dst[0] as f64;
    let dg = dst[1] as f64;
    let db = dst[2] as f64;
    let s = sa / 255.0;
    let d = da / 255.0;

    match mode {
        3 => {
            let oa = (da + sa).min(255.0);
            dst[0] = clampi(dr + sr * s);
            dst[1] = clampi(dg + sg * s);
            dst[2] = clampi(db + sb * s);
            dst[3] = clampi(oa);
        }
        12 => {
            let oa = (da + sa).min(255.0);
            let rr = dr * d + sr * s;
            let gg = dg * d + sg * s;
            let bb = db * d + sb * s;
            if oa > 0.0 {
                dst[0] = clampi(rr * 255.0 / oa);
                dst[1] = clampi(gg * 255.0 / oa);
                dst[2] = clampi(bb * 255.0 / oa);
                dst[3] = clampi(oa);
            }
        }
        4 => {
            let oa = da.max(sa);
            dst[0] = clampi(dr - sr * s);
            dst[1] = clampi(dg - sg * s);
            dst[2] = clampi(db - sb * s);
            dst[3] = clampi(oa);
        }
        5 | 8 | 9 | 10 | 11 | 13..=28 => {
            let (br, bg, bb) = if mode >= 13 {
                (
                    ps_blend(dr, sr, mode),
                    ps_blend(dg, sg, mode),
                    ps_blend(db, sb, mode),
                )
            } else {
                (
                    legacy_blend(dr, sr, mode),
                    legacy_blend(dg, sg, mode),
                    legacy_blend(db, sb, mode),
                )
            };
            let oa = s + d * (1.0 - s);
            if oa <= 0.0 {
                dst[0] = 0;
                dst[1] = 0;
                dst[2] = 0;
                dst[3] = 0;
                return;
            }
            let rr = (br * s + dr * d * (1.0 - s)) / oa;
            let gg = (bg * s + dg * d * (1.0 - s)) / oa;
            let b2 = (bb * s + db * d * (1.0 - s)) / oa;
            dst[0] = clampi(rr);
            dst[1] = clampi(gg);
            dst[2] = clampi(b2);
            dst[3] = clampi(oa * 255.0);
        }
        _ => {
            let oa = s + d * (1.0 - s);
            if oa <= 0.0 {
                dst[0] = 0;
                dst[1] = 0;
                dst[2] = 0;
                dst[3] = 0;
                return;
            }
            let rr = (sr * s + dr * d * (1.0 - s)) / oa;
            let gg = (sg * s + dg * d * (1.0 - s)) / oa;
            let bb = (sb * s + db * d * (1.0 - s)) / oa;
            dst[0] = clampi(rr);
            dst[1] = clampi(gg);
            dst[2] = clampi(bb);
            dst[3] = clampi(oa * 255.0);
        }
    }
}

/// Interpolate two straight-alpha pixels (premultiplied lerp avoids fringes).
pub fn blend_straight(a: [u8; 4], b: [u8; 4], t: f64) -> [u8; 4] {
    let a1 = a[3] as f64;
    let a2 = b[3] as f64;
    let oa = a1 + (a2 - a1) * t;
    if oa <= 0.0 {
        return [0, 0, 0, 0];
    }
    let r = (a[0] as f64 * a1 * (1.0 - t) + b[0] as f64 * a2 * t) / oa;
    let g = (a[1] as f64 * a1 * (1.0 - t) + b[1] as f64 * a2 * t) / oa;
    let bl = (a[2] as f64 * a1 * (1.0 - t) + b[2] as f64 * a2 * t) / oa;
    [clampi(r), clampi(g), clampi(bl), clampi(oa)]
}

pub fn fill_rect(
    buf: &mut [u8],
    buf_w: usize,
    buf_h: usize,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    color: u32,
    opacity: u32,
) {
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(buf_w as i64).max(0) as usize;
    let y1 = (y + h).min(buf_h as i64).max(0) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let a = ((((color >> 24) & 0xFF) * opacity.min(255)) / 255) as u8;
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;
    for py in y0..y1 {
        for px in x0..x1 {
            let i = (py * buf_w + px) * 4;
            buf[i] = r;
            buf[i + 1] = g;
            buf[i + 2] = b;
            buf[i + 3] = a;
        }
    }
}

#[inline]
pub fn get_px(buf: &[u8], w: usize, h: usize, x: i64, y: i64) -> [u8; 4] {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return [0, 0, 0, 0];
    }
    let i = (y as usize * w + x as usize) * 4;
    if i + 4 > buf.len() {
        return [0, 0, 0, 0];
    }
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

#[inline]
fn get_px_u32(buf: &[u8], w: usize, h: usize, x: i64, y: i64) -> u32 {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return 0;
    }
    let i = (y as usize * w + x as usize) * 4;
    if i + 4 > buf.len() {
        return 0;
    }
    u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]])
}

/// Bilinear sample with 16.16 fixed-point source coordinates and integer
/// 16-bit fractional weights (reference TVPInterpStretch* / TVPInterpLinTrans*
/// kernel semantics, with one final rounding step).
#[inline]
fn sample_bilinear_fixed(src: &[u8], sw: usize, sh: usize, fx: i64, fy: i64) -> [u8; 4] {
    let x0 = fx >> 16;
    let y0 = fy >> 16;
    let tx = (fx & 0xffff) as u64;
    let ty = (fy & 0xffff) as u64;
    let p00 = get_px_u32(src, sw, sh, x0, y0);
    let p10 = get_px_u32(src, sw, sh, x0 + 1, y0);
    let p01 = get_px_u32(src, sw, sh, x0, y0 + 1);
    let p11 = get_px_u32(src, sw, sh, x0 + 1, y0 + 1);
    let wx1 = tx;
    let wy1 = ty;
    let wx0 = 65536 - tx;
    let wy0 = 65536 - ty;
    let w00 = wx0 * wy0;
    let w10 = wx1 * wy0;
    let w01 = wx0 * wy1;
    let w11 = wx1 * wy1;
    let mix = |shift: u32| -> u8 {
        let a = ((p00 >> shift) & 0xff) as u64;
        let b = ((p10 >> shift) & 0xff) as u64;
        let c = ((p01 >> shift) & 0xff) as u64;
        let d = ((p11 >> shift) & 0xff) as u64;
        let acc = a * w00 + b * w10 + c * w01 + d * w11;
        ((acc + 0x8000_0000) >> 32) as u8
    };
    [mix(0), mix(8), mix(16), mix(24)]
}

#[inline]
fn sample_nearest_fixed(src: &[u8], sw: usize, sh: usize, fx: i64, fy: i64) -> [u8; 4] {
    get_px_u32(src, sw, sh, fx >> 16, fy >> 16).to_le_bytes()
}

/// Composite `src` (sw×sh RGBA) onto `dst` at (dx, dy) with blending mode and
/// opacity. Used for copyRect / operateRect / layer compositing.
#[allow(clippy::too_many_arguments)]
pub fn blit(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    dx: i64,
    dy: i64,
    dst_clip: Option<(i64, i64, i64, i64)>,
    src: &[u8],
    sw: usize,
    sh: usize,
    mode: i64,
    opacity: u32,
) {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
    for sy in 0..sh {
        let ty = dy + sy as i64;
        if ty < cy0 || ty >= cy1 || ty < 0 || ty >= dh as i64 {
            continue;
        }
        for sx in 0..sw {
            let tx = dx + sx as i64;
            if tx < cx0 || tx >= cx1 || tx < 0 || tx >= dw as i64 {
                continue;
            }
            let si = (sy * sw + sx) * 4;
            if si + 4 > src.len() {
                continue;
            }
            let px = [src[si], src[si + 1], src[si + 2], src[si + 3]];
            let di = (ty as usize * dw + tx as usize) * 4;
            if di + 4 <= dst.len() {
                blend_pixel(&mut dst[di..di + 4], px, opacity, mode);
            }
        }
    }
}

/// Sampling kernels for stretch/affine blits (tTVPBBStretchType).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleMode {
    Nearest,
    Linear,
    Cubic,
    Lanczos2,
    Lanczos3,
    AreaAvg,
}

pub fn sample_mode_of(stretch_type: i64) -> SampleMode {
    match stretch_type & 0xFFFF {
        0 => SampleMode::Nearest,
        1 | 2 | 4 => SampleMode::Linear,
        3 | 5 => SampleMode::Cubic,
        6 | 7 => SampleMode::Lanczos2,
        8 | 9 => SampleMode::Lanczos3,
        14 | 15 => SampleMode::AreaAvg,
        _ => SampleMode::Linear,
    }
}

fn cubic_weight(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

fn lanczos_weight(x: f64, a: f64) -> f64 {
    let x = x.abs();
    if x < 1e-9 {
        return 1.0;
    }
    if x >= a {
        return 0.0;
    }
    let pix = std::f64::consts::PI * x;
    (a * (pix / a).sin() * pix.sin()) / (pix * pix)
}

fn sample_kernel(src: &[u8], sw: usize, sh: usize, fx: f64, fy: f64, mode: SampleMode) -> [u8; 4] {
    match mode {
        SampleMode::Nearest => get_px(src, sw, sh, fx.floor() as i64, fy.floor() as i64),
        SampleMode::AreaAvg => {
            let x0 = fx.floor() as i64;
            let y0 = fy.floor() as i64;
            let tx = fx - x0 as f64;
            let ty = fy - y0 as f64;
            let mut acc = [0f64; 4];
            for (oy, wy) in [(0, 1.0 - ty), (1, ty)] {
                for (ox, wx) in [(0, 1.0 - tx), (1, tx)] {
                    let p = get_px(src, sw, sh, x0 + ox, y0 + oy);
                    for c in 0..4 {
                        acc[c] += p[c] as f64 * wx * wy;
                    }
                }
            }
            [clampi(acc[0]), clampi(acc[1]), clampi(acc[2]), clampi(acc[3])]
        }
        SampleMode::Linear => {
            let x0 = fx.floor() as i64;
            let y0 = fy.floor() as i64;
            let tx = fx - x0 as f64;
            let ty = fy - y0 as f64;
            let p00 = get_px(src, sw, sh, x0, y0);
            let p10 = get_px(src, sw, sh, x0 + 1, y0);
            let p01 = get_px(src, sw, sh, x0, y0 + 1);
            let p11 = get_px(src, sw, sh, x0 + 1, y0 + 1);
            let mut out = [0u8; 4];
            for c in 0..4 {
                let top = p00[c] as f64 * (1.0 - tx) + p10[c] as f64 * tx;
                let bot = p01[c] as f64 * (1.0 - tx) + p11[c] as f64 * tx;
                out[c] = clampi(top * (1.0 - ty) + bot * ty);
            }
            out
        }
        SampleMode::Cubic | SampleMode::Lanczos2 | SampleMode::Lanczos3 => {
            let radius: i64 = if mode == SampleMode::Lanczos3 { 3 } else { 2 };
            let cx = fx.floor() as i64;
            let cy = fy.floor() as i64;
            let dx = fx - cx as f64;
            let dy = fy - cy as f64;
            let mut acc = [0f64; 4];
            let mut wsum = 0.0f64;
            for j in -(radius - 1)..=radius {
                let wy = match mode {
                    SampleMode::Cubic => cubic_weight(j as f64 - dy),
                    SampleMode::Lanczos2 => lanczos_weight(j as f64 - dy, 2.0),
                    _ => lanczos_weight(j as f64 - dy, 3.0),
                };
                for i in -(radius - 1)..=radius {
                    let wx = match mode {
                        SampleMode::Cubic => cubic_weight(i as f64 - dx),
                        SampleMode::Lanczos2 => lanczos_weight(i as f64 - dx, 2.0),
                        _ => lanczos_weight(i as f64 - dx, 3.0),
                    };
                    let wgt = wx * wy;
                    if wgt == 0.0 {
                        continue;
                    }
                    let p = get_px(src, sw, sh, cx + i, cy + j);
                    for c in 0..4 {
                        acc[c] += p[c] as f64 * wgt;
                    }
                    wsum += wgt;
                }
            }
            if wsum.abs() < 1e-9 {
                return [0, 0, 0, 0];
            }
            [
                clampi(acc[0] / wsum),
                clampi(acc[1] / wsum),
                clampi(acc[2] / wsum),
                clampi(acc[3] / wsum),
            ]
        }
    }
}

#[inline]
fn blend_sampled(
    dst: &mut [u8],
    di: usize,
    sx: [u8; 4],
    method: crate::render::layer_blend::BltMethod,
    opacity: u32,
    hda: bool,
) {
    let dp = crate::render::layer_blend::pack_px([dst[di], dst[di + 1], dst[di + 2], dst[di + 3]]);
    let sp = crate::render::layer_blend::pack_px(sx);
    let rp = crate::render::layer_blend::apply_pixel(dp, sp, method, opacity, hda);
    let o = crate::render::layer_blend::unpack_px(rp);
    dst[di..di + 4].copy_from_slice(&o);
}

// ---------------------------------------------------------------------------
// Row-based sampling + SIMD blending for stretch / affine blits
// ---------------------------------------------------------------------------

#[inline]
fn div_floor_i64(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b != 0 && a < 0 {
        q - 1
    } else {
        q
    }
}

#[inline]
fn div_ceil_i64(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b != 0 && a > 0 {
        q + 1
    } else {
        q
    }
}

/// Inclusive range of `dx` in `0..len` where `lo <= f0 + step * dx <= hi`
/// (with `step` of either sign), mirroring the scalar per-pixel test.
fn valid_span(f0: i64, step: i64, lo: i64, hi: i64, len: usize) -> Option<(usize, usize)> {
    if len == 0 || lo > hi {
        return None;
    }
    let (a, b) = if step > 0 {
        (div_ceil_i64(lo - f0, step), div_floor_i64(hi - f0, step))
    } else if step < 0 {
        let s = -step;
        (div_ceil_i64(f0 - hi, s), div_floor_i64(f0 - lo, s))
    } else if lo <= f0 && f0 <= hi {
        (0, len as i64 - 1)
    } else {
        return None;
    };
    let a = a.max(0);
    let b = b.min(len as i64 - 1);
    if a > b {
        return None;
    }
    Some((a as usize, b as usize))
}

/// Nearest sample returning the raw LE pixel word (0 when outside bounds).
#[inline]
fn sample_nearest_raw(src: &[u8], sw: usize, sh: usize, fx: i64, fy: i64) -> u32 {
    let x = fx >> 16;
    let y = fy >> 16;
    if x < 0 || y < 0 || x >= sw as i64 || y >= sh as i64 {
        return 0;
    }
    let i = (y as usize * sw + x as usize) * 4;
    if i + 4 > src.len() {
        return 0;
    }
    u32::from_le_bytes([src[i], src[i + 1], src[i + 2], src[i + 3]])
}

/// Bilinear sample with an interior fast path avoiding four per-corner bounds
/// checks. Caller guarantees `src.len() >= sw * sh * 4`.
#[inline]
fn sample_bilinear_fixed_fast(src: &[u8], sw: usize, sh: usize, fx: i64, fy: i64) -> [u8; 4] {
    let x0 = fx >> 16;
    let y0 = fy >> 16;
    let tx = (fx & 0xffff) as u64;
    let ty = (fy & 0xffff) as u64;
    let (p00, p10, p01, p11) =
        if x0 >= 0 && y0 >= 0 && (x0 as usize + 1) < sw && (y0 as usize + 1) < sh {
            let i00 = (y0 as usize * sw + x0 as usize) * 4;
            let i10 = i00 + 4;
            let i01 = i00 + sw * 4;
            let i11 = i01 + 4;
            let rd = |i: usize| u32::from_le_bytes([src[i], src[i + 1], src[i + 2], src[i + 3]]);
            (rd(i00), rd(i10), rd(i01), rd(i11))
        } else {
            (
                get_px_u32(src, sw, sh, x0, y0),
                get_px_u32(src, sw, sh, x0 + 1, y0),
                get_px_u32(src, sw, sh, x0, y0 + 1),
                get_px_u32(src, sw, sh, x0 + 1, y0 + 1),
            )
        };
    let wx1 = tx;
    let wy1 = ty;
    let wx0 = 65536 - tx;
    let wy0 = 65536 - ty;
    let w00 = wx0 * wy0;
    let w10 = wx1 * wy0;
    let w01 = wx0 * wy1;
    let w11 = wx1 * wy1;
    let mix = |shift: u32| -> u8 {
        let a = ((p00 >> shift) & 0xff) as u64;
        let b = ((p10 >> shift) & 0xff) as u64;
        let c = ((p01 >> shift) & 0xff) as u64;
        let d = ((p11 >> shift) & 0xff) as u64;
        ((a * w00 + b * w10 + c * w01 + d * w11 + 0x8000_0000) >> 32) as u8
    };
    [mix(0), mix(8), mix(16), mix(24)]
}

/// Fill `scratch` with sampled source pixels at 16.16 fixed-point coordinates.
fn sample_row(
    scratch: &mut [u32],
    src: &[u8],
    sw: usize,
    sh: usize,
    fx0: i64,
    fy0: i64,
    step_x: i64,
    step_y: i64,
    mode: SampleMode,
) {
    match mode {
        SampleMode::Nearest => {
            let mut fx = fx0;
            let mut fy = fy0;
            for slot in scratch.iter_mut() {
                *slot = sample_nearest_raw(src, sw, sh, fx, fy);
                fx += step_x;
                fy += step_y;
            }
        }
        SampleMode::Linear | SampleMode::AreaAvg => {
            let mut fx = fx0;
            let mut fy = fy0;
            for slot in scratch.iter_mut() {
                let px = sample_bilinear_fixed_fast(src, sw, sh, fx - 0x8000, fy - 0x8000);
                *slot = u32::from_le_bytes(px);
                fx += step_x;
                fy += step_y;
            }
        }
        _ => {
            let mut fx = fx0;
            let mut fy = fy0;
            for slot in scratch.iter_mut() {
                let px = sample_kernel(
                    src,
                    sw,
                    sh,
                    fx as f64 / 65536.0 - 0.5,
                    fy as f64 / 65536.0 - 0.5,
                    mode,
                );
                *slot = u32::from_le_bytes(px);
                fx += step_x;
                fy += step_y;
            }
        }
    }
}

#[inline]
fn fits_i32(v: i64) -> bool {
    v >= i32::MIN as i64 && v <= i32::MAX as i64
}

/// Blend pixels with a zero source sample (the scalar `get_px` out-of-bounds
/// result). Used for the few edge pixels outside the source image.
#[inline]
fn blend_zero_span(
    dst: *mut u32,
    len: usize,
    method: crate::render::layer_blend::BltMethod,
    opacity: u32,
    hda: bool,
) {
    let op = opacity.min(255);
    if len == 0 || op == 0 || method == crate::render::layer_blend::BltMethod::AddAlphaOnAlpha {
        return;
    }
    for i in 0..len {
        unsafe {
            let d = std::ptr::read_unaligned(dst.add(i));
            let out = crate::render::layer_blend::apply_pixel(d, 0, method, op, hda);
            std::ptr::write_unaligned(dst.add(i), out);
        }
    }
}

/// Blend a whole segment with a zero source sample using the SIMD row kernel.
fn blend_zero_segment(
    dst: *mut u32,
    len: usize,
    method: crate::render::layer_blend::BltMethod,
    opacity: u32,
    hda: bool,
) {
    static ZERO_ROW: [u32; 1024] = [0; 1024];
    let mut done = 0;
    while done < len {
        let chunk = (len - done).min(ZERO_ROW.len());
        unsafe {
            crate::render::layer_blend::blend_row_raw(
                dst.add(done),
                ZERO_ROW.as_ptr(),
                chunk,
                method,
                opacity,
                hda,
            );
        }
        done += chunk;
    }
}

/// Stretch-blit a source rectangle into a destination rectangle with the given
/// blt method.
#[allow(clippy::too_many_arguments)]
pub fn stretch_blit(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    drect: (i64, i64, i64, i64),
    dst_clip: Option<(i64, i64, i64, i64)>,
    src: &[u8],
    sw: usize,
    sh: usize,
    srect: (i64, i64, i64, i64),
    method: crate::render::layer_blend::BltMethod,
    opacity: u32,
    stretch_type: i64,
    hda: bool,
) {
    let (dx, dy, dwid, dhei) = drect;
    let (sx, sy, swid, shei) = srect;
    if dwid <= 0 || dhei <= 0 || swid <= 0 || shei <= 0 || sw == 0 || sh == 0 {
        return;
    }
    let smode = sample_mode_of(stretch_type);
    let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
    let tx0 = dx.max(cx0.max(0));
    let tx1 = (dx + dwid).min(cx1.min(dw as i64));
    let ty0 = dy.max(cy0.max(0));
    let ty1 = (dy + dhei).min(cy1.min(dh as i64));
    if tx0 >= tx1 || ty0 >= ty1 {
        return;
    }
    // 16.16 fixed-point stepping (reference TVPDoAffineLoop / stretch kernels).
    let step_x = ((swid as i64) << 16) / dwid;
    let step_y = ((shei as i64) << 16) / dhei;
    let fx_row0 = ((sx as i64) << 16) + (tx0 - dx) * step_x;
    let fast_ok = src.len() >= sw.saturating_mul(sh).saturating_mul(4)
        && dst.len() >= dw.saturating_mul(dh).saturating_mul(4);
    if !fast_ok {
        // Truncated buffer fallback (legacy per-pixel path).
        for ty in ty0..ty1 {
            let fy = ((sy as i64) << 16) + (ty - dy) * step_y;
            let mut fx = fx_row0;
            let dst_row = ty as usize * dw;
            for tx in tx0..tx1 {
                let px = match smode {
                    SampleMode::Nearest => sample_nearest_fixed(src, sw, sh, fx, fy),
                    SampleMode::Linear | SampleMode::AreaAvg => {
                        sample_bilinear_fixed(src, sw, sh, fx - 0x8000, fy - 0x8000)
                    }
                    _ => sample_kernel(
                        src,
                        sw,
                        sh,
                        fx as f64 / 65536.0 - 0.5,
                        fy as f64 / 65536.0 - 0.5,
                        smode,
                    ),
                };
                let di = (dst_row + tx as usize) * 4;
                if di + 4 <= dst.len() {
                    blend_sampled(dst, di, px, method, opacity, hda);
                }
                fx += step_x;
            }
        }
        return;
    }
    let count = (tx1 - tx0) as usize;
    let op = opacity.min(255);
    let combined = if smode == SampleMode::Nearest {
        crate::render::simd::kernels().and_then(|k| {
            crate::render::layer_blend::kernel_op_for(method, op == 255, hda)
                .map(|op_id| (k, op_id))
        })
    } else {
        None
    };
    if let Some((k, op_id)) = combined {
        let dst_base = dst.as_mut_ptr();
        let x_max_fixed = ((sw as i64) << 16) - 1;
        let y_max_fixed = ((sh as i64) << 16) - 1;
        let lanes = k.lanes;
        for ty in ty0..ty1 {
            let fy = ((sy as i64) << 16) + (ty - dy) * step_y;
            let dst_row =
                unsafe { dst_base.add((ty as usize * dw + tx0 as usize) * 4) as *mut u32 };
            if fy < 0 || fy > y_max_fixed {
                blend_zero_segment(dst_row, count, method, op, hda);
                continue;
            }
            let Some((xa, xb)) = valid_span(fx_row0, step_x, 0, x_max_fixed, count) else {
                blend_zero_segment(dst_row, count, method, op, hda);
                continue;
            };
            if xa > 0 {
                blend_zero_span(dst_row, xa, method, op, hda);
            }
            if xb + 1 < count {
                unsafe {
                    blend_zero_span(dst_row.add(xb + 1), count - xb - 1, method, op, hda);
                }
            }
            let span_len = xb - xa + 1;
            let fx_start = fx_row0 + xa as i64 * step_x;
            let y_idx = (fy >> 16) as usize;
            let can_simd = fits_i32(fx_start) && fits_i32(step_x);
            let vec_len = if can_simd { span_len & !(lanes - 1) } else { 0 };
            if vec_len > 0 {
                let src_row = unsafe { src.as_ptr().add(y_idx * sw * 4) } as *const u32;
                unsafe {
                    (k.stretch[op_id as usize])(
                        dst_row.add(xa),
                        vec_len,
                        src_row,
                        fx_start as i32,
                        step_x as i32,
                        op,
                    );
                }
            }
            let mut fx = fx_start + vec_len as i64 * step_x;
            for j in vec_len..span_len {
                let s = sample_nearest_raw(src, sw, sh, fx, fy);
                unsafe {
                    let d = std::ptr::read_unaligned(dst_row.add(xa + j));
                    let out = crate::render::layer_blend::apply_pixel(d, s, method, op, hda);
                    std::ptr::write_unaligned(dst_row.add(xa + j), out);
                }
                fx += step_x;
            }
        }
        return;
    }
    let mut scratch = vec![0u32; count];
    let dst_base = dst.as_mut_ptr();
    for ty in ty0..ty1 {
        let fy = ((sy as i64) << 16) + (ty - dy) * step_y;
        sample_row(&mut scratch, src, sw, sh, fx_row0, fy, step_x, 0, smode);
        let di = (ty as usize * dw + tx0 as usize) * 4;
        unsafe {
            crate::render::layer_blend::blend_row_raw(
                dst_base.add(di) as *mut u32,
                scratch.as_ptr(),
                count,
                method,
                opacity,
                hda,
            );
        }
    }
}

/// Affine-blit the source rectangle using a 2D affine matrix
/// `[a, b, c, d, tx, ty]` where `x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`.
#[allow(clippy::too_many_arguments)]
pub fn affine_blit(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    dst_clip: Option<(i64, i64, i64, i64)>,
    dst_bounds: (i64, i64, i64, i64),
    src: &[u8],
    sw: usize,
    sh: usize,
    srect: (i64, i64, i64, i64),
    mat: [f64; 6],
    method: crate::render::layer_blend::BltMethod,
    opacity: u32,
    stretch_type: i64,
    clear: bool,
    hda: bool,
) {
    let (sx, sy, swid, shei) = srect;
    if sw == 0 || sh == 0 || swid <= 0 || shei <= 0 {
        return;
    }
    let [a, b, c, d, tx, ty] = mat;
    let det = a * d - b * c;
    if det.abs() < 1e-12 {
        return;
    }
    let smode = sample_mode_of(stretch_type);
    let (bx0, by0, bx1, by1) = dst_bounds;
    let corners = [
        (sx as f64, sy as f64),
        (sx as f64, sy as f64 + shei as f64),
        (sx as f64 + swid as f64, sy as f64),
        (sx as f64 + swid as f64, sy as f64 + shei as f64),
    ];
    let mut minx = f64::INFINITY;
    let mut maxx = f64::NEG_INFINITY;
    let mut miny = f64::INFINITY;
    let mut maxy = f64::NEG_INFINITY;
    for (px, py) in corners {
        let qx = a * px + c * py + tx;
        let qy = b * px + d * py + ty;
        minx = minx.min(qx);
        maxx = maxx.max(qx);
        miny = miny.min(qy);
        maxy = maxy.max(qy);
    }
    let rx0 = (minx.floor() as i64 - 1).max(bx0);
    let ry0 = (miny.floor() as i64 - 1).max(by0);
    let rx1 = (maxx.ceil() as i64 + 2).min(bx1);
    let ry1 = (maxy.ceil() as i64 + 2).min(by1);
    let fast_ok = dst.len() >= dw.saturating_mul(dh).saturating_mul(4)
        && src.len() >= sw.saturating_mul(sh).saturating_mul(4);
    if clear {
        if fast_ok {
            let cx0 = rx0.max(0).min(dw as i64);
            let cx1 = rx1.min(dw as i64).max(0);
            let cy0 = ry0.max(0).min(dh as i64);
            let cy1 = ry1.min(dh as i64).max(0);
            if cx0 < cx1 && cy0 < cy1 {
                let row_bytes = (cx1 - cx0) as usize * 4;
                let base = dst.as_mut_ptr();
                for y in cy0..cy1 {
                    let off = (y as usize * dw + cx0 as usize) * 4;
                    unsafe {
                        std::ptr::write_bytes(base.add(off), 0, row_bytes);
                    }
                }
            }
        } else {
            for y in ry0..ry1 {
                if y < 0 || y >= dh as i64 {
                    continue;
                }
                for x in rx0..rx1 {
                    if x < 0 || x >= dw as i64 {
                        continue;
                    }
                    let di = (y as usize * dw + x as usize) * 4;
                    if di + 4 <= dst.len() {
                        dst[di..di + 4].copy_from_slice(&[0, 0, 0, 0]);
                    }
                }
            }
        }
    }
    let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
    let inv = 1.0 / det;
    let px0 = rx0.max(cx0.max(0));
    let px1 = rx1.min(cx1.min(dw as i64));
    let py0 = ry0.max(cy0.max(0));
    let py1 = ry1.min(cy1.min(dh as i64));
    if px0 >= px1 || py0 >= py1 {
        return;
    }
    // 16.16 fixed-point inverse step per destination column/row.
    let dsx = d * inv;
    let dsy = -b * inv;
    let step_x = (dsx * 65536.0).round() as i64;
    let step_y = (dsy * 65536.0).round() as i64;
    let lo_x = ((sx) << 16) - 0x8000;
    let hi_x = ((sx + swid) << 16) + 0x8000;
    let lo_y = ((sy) << 16) - 0x8000;
    let hi_y = ((sy + shei) << 16) + 0x8000;
    if !fast_ok {
        // Truncated buffer fallback (legacy per-pixel path).
        for py in py0..py1 {
            let qx0 = px0 as f64 + 0.5 - tx;
            let qy = py as f64 + 0.5 - ty;
            let srcx = (d * qx0 - c * qy) * inv;
            let srcy = (-b * qx0 + a * qy) * inv;
            let mut fx = (srcx * 65536.0).floor() as i64;
            let mut fy = (srcy * 65536.0).floor() as i64;
            let dst_row = py as usize * dw;
            for px in px0..px1 {
                if fx >= lo_x && fx <= hi_x && fy >= lo_y && fy <= hi_y {
                    let px_s = match smode {
                        SampleMode::Nearest => sample_nearest_fixed(src, sw, sh, fx, fy),
                        SampleMode::Linear | SampleMode::AreaAvg => {
                            sample_bilinear_fixed(src, sw, sh, fx - 0x8000, fy - 0x8000)
                        }
                        _ => sample_kernel(
                            src,
                            sw,
                            sh,
                            fx as f64 / 65536.0 - 0.5,
                            fy as f64 / 65536.0 - 0.5,
                            smode,
                        ),
                    };
                    let di = (dst_row + px as usize) * 4;
                    if di + 4 <= dst.len() {
                        blend_sampled(dst, di, px_s, method, opacity, hda);
                    }
                }
                fx += step_x;
                fy += step_y;
            }
        }
        return;
    }
    let count = (px1 - px0) as usize;
    let op = opacity.min(255);
    let combined = if smode == SampleMode::Nearest {
        crate::render::simd::kernels().and_then(|k| {
            crate::render::layer_blend::kernel_op_for(method, op == 255, hda)
                .map(|op_id| (k, op_id))
        })
    } else {
        None
    };
    if let Some((k, op_id)) = combined {
        let dst_base = dst.as_mut_ptr();
        let x_max_fixed = ((sw as i64) << 16) - 1;
        let y_max_fixed = ((sh as i64) << 16) - 1;
        let lanes = k.lanes;
        let pitch_i64 = (sw * 4) as i64;
        let pitch_ok = fits_i32(pitch_i64);
        let pitch = pitch_i64 as i32;
        for py in py0..py1 {
            let qx0 = px0 as f64 + 0.5 - tx;
            let qy = py as f64 + 0.5 - ty;
            let srcx = (d * qx0 - c * qy) * inv;
            let srcy = (-b * qx0 + a * qy) * inv;
            let fx0 = (srcx * 65536.0).floor() as i64;
            let fy0 = (srcy * 65536.0).floor() as i64;
            let Some((ix0, ix1)) = valid_span(fx0, step_x, lo_x, hi_x, count) else {
                continue;
            };
            let Some((iy0, iy1)) = valid_span(fy0, step_y, lo_y, hi_y, count) else {
                continue;
            };
            let a0 = ix0.max(iy0);
            let b0 = ix1.min(iy1);
            if a0 > b0 {
                continue;
            }
            let span_len = b0 - a0 + 1;
            let fx_s = fx0 + a0 as i64 * step_x;
            let fy_s = fy0 + a0 as i64 * step_y;
            let dst_row = unsafe {
                dst_base.add((py as usize * dw + (px0 as usize + a0)) * 4) as *mut u32
            };
            let img_x = valid_span(fx_s, step_x, 0, x_max_fixed, span_len);
            let img_y = valid_span(fy_s, step_y, 0, y_max_fixed, span_len);
            let in_img = match (img_x, img_y) {
                (Some((xa, xb)), Some((ya, yb))) => {
                    let ia = xa.max(ya);
                    let ib = xb.min(yb);
                    if ia <= ib {
                        Some((ia, ib))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some((ia, ib)) = in_img else {
                blend_zero_segment(dst_row, span_len, method, op, hda);
                continue;
            };
            if ia > 0 {
                blend_zero_span(dst_row, ia, method, op, hda);
            }
            if ib + 1 < span_len {
                unsafe {
                    blend_zero_span(dst_row.add(ib + 1), span_len - ib - 1, method, op, hda);
                }
            }
            let ilen = ib - ia + 1;
            let isx = fx_s + ia as i64 * step_x;
            let isy = fy_s + ia as i64 * step_y;
            let can_simd = pitch_ok
                && fits_i32(isx)
                && fits_i32(isy)
                && fits_i32(step_x)
                && fits_i32(step_y);
            let vec_len = if can_simd { ilen & !(lanes - 1) } else { 0 };
            if vec_len > 0 {
                unsafe {
                    (k.affine[op_id as usize])(
                        dst_row.add(ia),
                        vec_len,
                        src.as_ptr() as *const u32,
                        isx as i32,
                        isy as i32,
                        step_x as i32,
                        step_y as i32,
                        pitch,
                        op,
                    );
                }
            }
            let mut fx = isx + vec_len as i64 * step_x;
            let mut fy = isy + vec_len as i64 * step_y;
            for j in vec_len..ilen {
                let s = sample_nearest_raw(src, sw, sh, fx, fy);
                unsafe {
                    let d = std::ptr::read_unaligned(dst_row.add(ia + j));
                    let out = crate::render::layer_blend::apply_pixel(d, s, method, op, hda);
                    std::ptr::write_unaligned(dst_row.add(ia + j), out);
                }
                fx += step_x;
                fy += step_y;
            }
        }
        return;
    }
    let mut scratch = vec![0u32; count];
    let dst_base = dst.as_mut_ptr();
    for py in py0..py1 {
        let qx0 = px0 as f64 + 0.5 - tx;
        let qy = py as f64 + 0.5 - ty;
        let srcx = (d * qx0 - c * qy) * inv;
        let srcy = (-b * qx0 + a * qy) * inv;
        let fx0 = (srcx * 65536.0).floor() as i64;
        let fy0 = (srcy * 65536.0).floor() as i64;
        let Some((ix0, ix1)) = valid_span(fx0, step_x, lo_x, hi_x, count) else {
            continue;
        };
        let Some((iy0, iy1)) = valid_span(fy0, step_y, lo_y, hi_y, count) else {
            continue;
        };
        let a0 = ix0.max(iy0);
        let b0 = ix1.min(iy1);
        if a0 > b0 {
            continue;
        }
        let span_len = b0 - a0 + 1;
        let span = &mut scratch[..span_len];
        let fx_s = fx0 + a0 as i64 * step_x;
        let fy_s = fy0 + a0 as i64 * step_y;
        sample_row(span, src, sw, sh, fx_s, fy_s, step_x, step_y, smode);
        let di = (py as usize * dw + (px0 as usize + a0)) * 4;
        unsafe {
            crate::render::layer_blend::blend_row_raw(
                dst_base.add(di) as *mut u32,
                span.as_ptr(),
                span_len,
                method,
                opacity,
                hda,
            );
        }
    }
}

/// Compute an affine matrix from three destination points corresponding to the
/// top-left, top-right and bottom-left corners of the source rectangle.
pub fn matrix_from_points(
    srect: (i64, i64, i64, i64),
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
) -> [f64; 6] {
    let (sx, sy, sw, sh) = srect;
    let sw = sw.max(1) as f64;
    let sh = sh.max(1) as f64;
    let ux = (p1.0 - p0.0) / sw;
    let uy = (p1.1 - p0.1) / sw;
    let vx = (p2.0 - p0.0) / sh;
    let vy = (p2.1 - p0.1) / sh;
    [
        ux,
        uy,
        vx,
        vy,
        p0.0 - ux * sx as f64 - vx * sy as f64,
        p0.1 - uy * sx as f64 - vy * sy as f64,
    ]
}

/// Text drawing style used by Layer.drawText / ImageFunction.drawText.
pub struct TextStyle<'a> {
    pub font: &'a Font,
    /// Fallback face used when the primary font lacks a glyph
    /// (`FreeTypeFontRasterizer::ApplyFallbackFace`).
    pub fallback: Option<&'a Font>,
    pub px_size: f32,
    /// Script colour 0xRRGGBB (already mapped through `TVPToActualColor`).
    pub color: u32,
    /// Signed opacity (negative values erase on the dfAlpha face).
    pub opacity: i64,
    pub antialias: bool,
    pub bold: bool,
    pub italic: bool,
    pub vertical: bool,
    pub angle: f64,
    pub strikeout: bool,
    pub underline: bool,
    /// Original `shadowlevel` drawing parameter: 0 = none, 255 = plain shadow,
    /// other values = blur emphasis.
    pub shadow_level: i64,
    /// Shadow/edge colour 0xRRGGBB.
    pub shadow_color: u32,
    /// Original `shadowwidth` (blur extent).
    pub shadow_width: i64,
    pub shadow_ofs_x: i64,
    pub shadow_ofs_y: i64,
    /// Destination layer draw face (`dfAlpha` / `dfOpaque` / `dfAddAlpha`).
    pub dest_face: i64,
}

impl<'a> TextStyle<'a> {
    pub fn simple(font: &'a Font, px_size: f32, color: u32, opacity: u32) -> Self {
        TextStyle {
            font,
            fallback: None,
            px_size,
            color,
            opacity: opacity.min(255) as i64,
            antialias: true,
            bold: false,
            italic: false,
            vertical: false,
            angle: 0.0,
            strikeout: false,
            underline: false,
            shadow_level: 0,
            shadow_color: 0,
            shadow_width: 0,
            shadow_ofs_x: 0,
            shadow_ofs_y: 0,
            dest_face: crate::render::layer_blend::DF_ALPHA,
        }
    }
}

struct RasterGlyph {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    cov: Vec<u8>,
    advance: f32,
}

/// Choose the face that actually provides `ch`: the primary font when it has
/// the glyph, otherwise the fallback face, otherwise the primary font.
pub fn pick_glyph_font<'a>(primary: &'a Font, fallback: Option<&'a Font>, ch: char) -> &'a Font {
    if primary.has_glyph(ch) {
        return primary;
    }
    if let Some(fb) = fallback {
        if fb.has_glyph(ch) {
            return fb;
        }
    }
    primary
}

fn rasterize_glyph(
    font: &Font,
    fallback: Option<&Font>,
    ch: char,
    px: f32,
    bold: bool,
    italic: bool,
) -> RasterGlyph {
    let font = pick_glyph_font(font, fallback, ch);
    let (metrics, mut cov) = font.rasterize(ch, px);
    let mut x = metrics.xmin as i64;
    let mut y = metrics.ymin as i64;
    let mut w = metrics.width;
    let mut h = metrics.height;
    if italic && w > 0 && h > 0 {
        // Approximate FreeType's oblique transform (12 degree shear).
        let shear = (h as f32 * 0.2).round() as i64;
        let nw = w + shear.max(0) as usize;
        let mut out = vec![0u8; nw * h];
        for yy in 0..h {
            let shift = (shear as f64 * (1.0 - yy as f64 / h.max(1) as f64)).round() as i64;
            for xx in 0..w {
                let nx = xx as i64 + shift.max(0);
                if nx >= 0 && (nx as usize) < nw {
                    out[yy * nw + nx as usize] = cov[yy * w + xx];
                }
            }
        }
        cov = out;
        w = nw;
    }
    if !bold || w == 0 || h == 0 {
        return RasterGlyph {
            x,
            y,
            w: w as i64,
            h: h as i64,
            cov,
            advance: metrics.advance_width,
        };
    }
    // Synthetic embolden matching FreeType's FT_GlyphSlot_Embolden outline
    // expansion (total growth xstr/64 px in both axes, xstr = ppem*64/24).
    let bound = metrics.bounds;
    let xstr = ((px as f64 * 64.0).round() as i64) / 24;
    let half = xstr as f64 / 128.0;
    // Base bitmap geometry in glyph space (y measured upward from baseline).
    let base_xmin = bound.xmin as f64;
    let base_top = (bound.ymin + bound.height) as f64;
    let base_bottom = bound.ymin as f64;
    let base_right = base_xmin + bound.width as f64;
    let new_left = (base_xmin - half).floor() as i64;
    let new_right = (base_right + half).ceil() as i64;
    let new_top = (base_top + half).ceil() as i64;
    let new_bottom = (base_bottom - half).floor() as i64;
    let nw = (new_right - new_left).max(1) as usize;
    let nh = (new_top - new_bottom).max(1) as usize;
    // Bilinear sampler over the base coverage bitmap. Bitmap pixel (i,j)
    // centre corresponds to glyph coordinate (x + i + 0.5, top - j - 0.5).
    let bm_top = metrics.ymin as f64 + metrics.height as f64;
    let sample = |gx: f64, gy_above: f64| -> f64 {
        if w == 0 || h == 0 {
            return 0.0;
        }
        let u = gx - x as f64 - 0.5;
        let v = bm_top - gy_above - 0.5;
        let i0 = u.floor();
        let j0 = v.floor();
        let fu = u - i0;
        let fv = v - j0;
        let get = |ii: i64, jj: i64| -> f64 {
            if ii < 0 || jj < 0 || ii >= w as i64 || jj >= h as i64 {
                0.0
            } else {
                cov[jj as usize * w + ii as usize] as f64
            }
        };
        let i0 = i0 as i64;
        let j0 = j0 as i64;
        let top = get(i0, j0) * (1.0 - fu) + get(i0 + 1, j0) * fu;
        let bot = get(i0, j0 + 1) * (1.0 - fu) + get(i0 + 1, j0 + 1) * fu;
        top * (1.0 - fv) + bot * fv
    };
    let mut out = vec![0u8; nw * nh];
    let offs = [-half, 0.0, half];
    for row in 0..nh {
        let gy = new_top as f64 - row as f64 - 0.5;
        for col in 0..nw {
            let gx = new_left as f64 + col as f64 + 0.5;
            let mut mx = 0.0f64;
            for &oy in &offs {
                for &ox in &offs {
                    let v = sample(gx + ox, gy + oy);
                    if v > mx {
                        mx = v;
                    }
                }
            }
            out[row * nw + col] = mx.round().clamp(0.0, 255.0) as u8;
        }
    }
    cov = out;
    x = new_left;
    w = nw;
    h = nh;
    // y is the offset of the bitmap bottom edge: top_above - height.
    y = new_top as i64 - nh as i64;
    RasterGlyph {
        x,
        y,
        w: w as i64,
        h: h as i64,
        cov,
        advance: metrics.advance_width,
    }
}

#[inline]
fn fast_int_hypot(lx: i64, ly: i64) -> i64 {
    let lx = lx.abs();
    let ly = ly.abs();
    let (len1, len2) = if lx >= ly { (lx, ly) } else { (ly, lx) };
    let t = len2 + (len2 >> 1);
    len1 - (len1 >> 5) - (len1 >> 7) + (t >> 2) + (t >> 6)
}

/// Blurred shadow coverage bitmap (`tTVPCharacterData::Blur`).
struct ShadowMask {
    w: i64,
    h: i64,
    ox: i64,
    oy: i64,
    cov: Vec<u8>,
}

fn build_shadow_mask(gl: &RasterGlyph, gx: i64, gy: i64, st: &TextStyle) -> Option<ShadowMask> {
    let level = st.shadow_level;
    if level == 0 {
        return None;
    }
    if level == 255 && st.shadow_width == 0 {
        return Some(ShadowMask {
            w: gl.w,
            h: gl.h,
            ox: gx + st.shadow_ofs_x,
            oy: gy + st.shadow_ofs_y,
            cov: gl.cov.clone(),
        });
    }
    if st.shadow_width == 0 {
        let cov = gl
            .cov
            .iter()
            .map(|&c| {
                let a = (c as i64 * level) >> 8;
                if a >= 255 {
                    255u8
                } else if a < 0 {
                    0
                } else {
                    a as u8
                }
            })
            .collect();
        return Some(ShadowMask {
            w: gl.w,
            h: gl.h,
            ox: gx + st.shadow_ofs_x,
            oy: gy + st.shadow_ofs_y,
            cov,
        });
    }
    let bw = st.shadow_width.abs();
    if bw <= 0 || bw > 64 {
        return None;
    }
    let neww = gl.w + bw * 2;
    let newh = gl.h + bw * 2;
    if neww <= 0 || newh <= 0 {
        return None;
    }
    let mut lvsum = 0i64;
    for y in -bw..=bw {
        for x in -bw..=bw {
            let len = fast_int_hypot(x, y);
            if len <= bw {
                lvsum += bw - len + 1;
            }
        }
    }
    lvsum = if lvsum != 0 { (1 << 18) / lvsum } else { 1 << 18 };
    let mut out = vec![0u8; (neww * newh) as usize];
    for y in -bw..=bw {
        for x in -bw..=bw {
            let len = fast_int_hypot(x, y);
            if len > bw {
                continue;
            }
            let weight = bw - len + 1;
            let lev = (weight * lvsum * level) >> 8;
            for sy in 0..gl.h {
                let dy = y + sy + bw;
                if dy < 0 || dy >= newh {
                    continue;
                }
                for sx in 0..gl.w {
                    let dx = x + sx + bw;
                    if dx < 0 || dx >= neww {
                        continue;
                    }
                    let c = gl.cov[(sy * gl.w + sx) as usize] as i64;
                    if c == 0 {
                        continue;
                    }
                    let idx = (dy * neww + dx) as usize;
                    let a = out[idx] as i64 + ((c * lev) >> 18);
                    out[idx] = a.clamp(0, 255) as u8;
                }
            }
        }
    }
    Some(ShadowMask {
        w: neww,
        h: newh,
        ox: gx - st.shadow_width + st.shadow_ofs_x,
        oy: gy - st.shadow_width + st.shadow_ofs_y,
        cov: out,
    })
}

/// Draw text into an RGBA buffer. Returns the number of rows advanced.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_ex(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    dst_clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    text: &str,
    st: &TextStyle,
    prerender: Option<&crate::media::font::prerender::PrerenderFont>,
) -> i64 {
    if st.px_size <= 0.0 || dw == 0 || dh == 0 || text.is_empty() {
        return 0;
    }
    // Rotated text: rasterise unrotated into a scratch buffer and blit rotated
    // around the drawing origin (TJS font angle is in 1/10 degrees, CCW).
    if st.angle.abs() > 1e-6 {
        let theta = st.angle * std::f64::consts::PI / 1800.0;
        let tw = text_width_styled_fb(st.font, st.fallback, st.px_size, text, st.bold).ceil() as i64 + 2;
        let th = text_height(st.font, st.px_size, text).ceil() as i64 + 4;
        let pad = st.px_size.ceil() as i64 + 2;
        let sw = (tw + pad * 2).max(1) as usize;
        let sh = (th + pad * 2).max(1) as usize;
        let mut scratch = vec![0u8; sw * sh * 4];
        let st0 = TextStyle {
            font: st.font,
            fallback: st.fallback,
            px_size: st.px_size,
            color: st.color,
            opacity: st.opacity.max(0),
            antialias: st.antialias,
            bold: st.bold,
            italic: st.italic,
            vertical: st.vertical,
            angle: 0.0,
            strikeout: st.strikeout,
            underline: st.underline,
            shadow_level: st.shadow_level,
            shadow_color: st.shadow_color,
            shadow_width: st.shadow_width,
            shadow_ofs_x: st.shadow_ofs_x,
            shadow_ofs_y: st.shadow_ofs_y,
            dest_face: crate::render::layer_blend::DF_ALPHA,
        };
        draw_text_ex(&mut scratch, sw, sh, None, pad, pad, text, &st0, prerender);
        let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let method = match st.dest_face {
            crate::render::layer_blend::DF_ADDALPHA => {
                (crate::render::layer_blend::BltMethod::AlphaOnAddAlpha, false)
            }
            crate::render::layer_blend::DF_OPAQUE => (crate::render::layer_blend::BltMethod::Alpha, true),
            _ => (crate::render::layer_blend::BltMethod::AlphaOnAlpha, false),
        };
        for ly in 0..sh {
            for lx in 0..sw {
                let si = (ly * sw + lx) * 4;
                if scratch[si + 3] == 0 {
                    continue;
                }
                let fx = lx as f64 - pad as f64;
                let fy = ly as f64 - pad as f64;
                let dx = x + (fx * cos_t + fy * sin_t).round() as i64;
                let dy = y + (-fx * sin_t + fy * cos_t).round() as i64;
                if dx < cx0
                    || dx >= cx1
                    || dy < cy0
                    || dy >= cy1
                    || dx < 0
                    || dy < 0
                    || dx >= dw as i64
                    || dy >= dh as i64
                {
                    continue;
                }
                let di = (dy as usize * dw + dx as usize) * 4;
                if di + 4 <= dst.len() {
                    let dp = crate::render::layer_blend::pack_px([
                        dst[di],
                        dst[di + 1],
                        dst[di + 2],
                        dst[di + 3],
                    ]);
                    let sp = crate::render::layer_blend::pack_px([
                        scratch[si],
                        scratch[si + 1],
                        scratch[si + 2],
                        scratch[si + 3],
                    ]);
                    let rp = crate::render::layer_blend::apply_pixel(dp, sp, method.0, 255, method.1);
                    let o = crate::render::layer_blend::unpack_px(rp);
                    dst[di..di + 4].copy_from_slice(&o);
                }
            }
        }
        return th;
    }
    let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
    let metrics = st.font.horizontal_line_metrics(st.px_size);
    let ascent = metrics.map(|m| m.ascent).unwrap_or(st.px_size * 0.8);
    let line_height = metrics
        .map(|m| m.new_line_size)
        .unwrap_or(st.px_size * 1.2);
    let mut pen_x = x;
    let mut pen_y = y;
    let mut last_advance = line_height.round() as i64;
    let lines: Vec<&str> = text.split('\n').collect();
    for (li, line) in lines.iter().enumerate() {
        let line = line.trim_end_matches('\r');
        if li > 0 {
            pen_x = x;
            pen_y += line_height.round() as i64;
        }
        if st.vertical {
            let mut py = pen_y;
            for ch in line.chars() {
                let gl = rasterize_glyph(st.font, st.fallback, ch, st.px_size, st.bold, st.italic);
                let gx = pen_x + ((st.px_size - gl.advance).max(0.0) / 2.0) as i64 + gl.x;
                let gy = py - (gl.h + gl.y);
                draw_glyph_layer(dst, dw, dh, (cx0, cy0, cx1, cy1), &gl, gx, gy, st);
                py += glyph_advance_px_fb(st.font, st.fallback, ch, st.px_size, st.bold);
            }
            last_advance = py - pen_y;
            continue;
        }
        let baseline = pen_y + ascent.floor() as i64;
        let line_start_x = pen_x;
        for ch in line.chars() {
            if ch == '\r' {
                continue;
            }
            if let Some(pf) = prerender {
                if (ch as u32) <= 0xFFFF {
                    if let Some(pi) = pf.find(ch as u16) {
                        let item = pf.item(pi);
                        if item.width != 0 && item.height != 0 {
                            let (gw, gh, cov) = pf.retrieve(pi);
                            let gl = RasterGlyph {
                                x: 0,
                                y: 0,
                                w: gw,
                                h: gh,
                                cov,
                                advance: item.inc_x as f32,
                            };
                            let gx = pen_x + item.origin_x as i64;
                            let gy = baseline - item.origin_y as i64;
                            draw_glyph_layer(dst, dw, dh, (cx0, cy0, cx1, cy1), &gl, gx, gy, st);
                        }
                        pen_x += item.inc_x as i64;
                        continue;
                    }
                }
            }
            let gl = rasterize_glyph(st.font, st.fallback, ch, st.px_size, st.bold, st.italic);
            let gx = pen_x + gl.x;
            let gy = baseline - (gl.h + gl.y);
            draw_glyph_layer(dst, dw, dh, (cx0, cy0, cx1, cy1), &gl, gx, gy, st);
            pen_x += glyph_advance_px_fb(st.font, st.fallback, ch, st.px_size, st.bold);
        }
        if st.underline || st.strikeout {
            let thick = ((st.px_size / 16.0).round() as i64).max(1);
            let mut lines: Vec<(i64, i64)> = Vec::new();
            if st.underline {
                lines.push((baseline + (st.px_size * 0.10) as i64, thick));
            }
            if st.strikeout {
                lines.push((baseline - (st.px_size * 0.30) as i64, thick));
            }
            for (ly, th) in lines {
                for px in line_start_x..pen_x {
                    if px < cx0 || px >= cx1 || px < 0 || px >= dw as i64 {
                        continue;
                    }
                    for t in 0..th {
                        let py = ly + t;
                        if py < cy0 || py >= cy1 || py < 0 || py >= dh as i64 {
                            continue;
                        }
                        put_glyph_px(dst, dw, dh, px, py, 255, st.color, st.opacity, st.dest_face);
                    }
                }
            }
        }
        last_advance = line_height.round() as i64;
    }
    last_advance
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn put_glyph_px(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    px: i64,
    py: i64,
    cov: u8,
    color_rgb: u32,
    opacity: i64,
    dest_face: i64,
) {
    if cov == 0 || px < 0 || py < 0 || px >= dw as i64 || py >= dh as i64 {
        return;
    }
    let di = (py as usize * dw + px as usize) * 4;
    if di + 4 > dst.len() {
        return;
    }
    let d = crate::render::layer_blend::pack_px([dst[di], dst[di + 1], dst[di + 2], dst[di + 3]]);
    let r = if opacity >= 0 {
        crate::render::layer_blend::apply_glyph(
            d,
            crate::render::layer_blend::rgb_packed(color_rgb),
            cov,
            opacity.min(255) as u32,
            dest_face,
        )
    } else {
        crate::render::layer_blend::apply_glyph_remove(d, cov, (-opacity).min(255) as u32)
    };
    let o = crate::render::layer_blend::unpack_px(r);
    dst[di] = o[0];
    dst[di + 1] = o[1];
    dst[di + 2] = o[2];
    dst[di + 3] = o[3];
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph_layer(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    clip: (i64, i64, i64, i64),
    gl: &RasterGlyph,
    gx: i64,
    gy: i64,
    st: &TextStyle,
) {
    if st.opacity == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = clip;
    let put_cov = |dst: &mut [u8], px: i64, py: i64, cov: u8, color_rgb: u32| {
        if px < cx0 || py < cy0 || px >= cx1 || py >= cy1 {
            return;
        }
        put_glyph_px(dst, dw, dh, px, py, cov, color_rgb, st.opacity, st.dest_face);
    };
    if let Some(sh) = build_shadow_mask(gl, gx, gy, st) {
        for row in 0..sh.h {
            for col in 0..sh.w {
                let cov = sh.cov[(row * sh.w + col) as usize];
                if cov == 0 {
                    continue;
                }
                put_cov(dst, sh.ox + col, sh.oy + row, cov, st.shadow_color);
            }
        }
    }
    for row in 0..gl.h {
        for col in 0..gl.w {
            let cov = gl.cov[(row * gl.w + col) as usize];
            if cov == 0 {
                continue;
            }
            put_cov(dst, gx + col, gy + row, cov, st.color);
        }
    }
}

/// Legacy simple text drawing signature kept for convenience.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_to_buffer(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    font: &Font,
    px_size: f32,
    x: i64,
    y: i64,
    text: &str,
    color: u32,
    opacity: u32,
) {
    let st = TextStyle::simple(font, px_size, color, opacity);
    draw_text_ex(dst, dw, dh, None, x, y, text, &st, None);
}

/// Advance width of one character in whole pixels, matching the original
/// FreeType rasterizer (`FT_PosToInt(horiAdvance)` after optional synthetic
/// emboldening, which adds `(ppem * 64) / 24` in 26.6 units).
pub fn glyph_advance_px(font: &Font, ch: char, px: f32, bold: bool) -> i64 {
    font.advance_px(ch, px, bold)
}

/// Bold-aware advance with the reference glyph fallback face.
pub fn glyph_advance_px_fb(
    font: &Font,
    fallback: Option<&Font>,
    ch: char,
    px: f32,
    bold: bool,
) -> i64 {
    let f = pick_glyph_font(font, fallback, ch);
    f.advance_px(ch, px, bold)
}

/// Width in pixels of `text` using per-glyph integer advances (bold-aware).
pub fn text_width_styled(font: &Font, px: f32, text: &str, bold: bool) -> f32 {
    text_width_styled_fb(font, None, px, text, bold)
}

pub fn text_width_styled_fb(
    font: &Font,
    fallback: Option<&Font>,
    px: f32,
    text: &str,
    bold: bool,
) -> f32 {
    if px <= 0.0 {
        return 0.0;
    }
    let mut w = 0i64;
    for ch in text.chars() {
        w += glyph_advance_px_fb(font, fallback, ch, px, bold);
    }
    w as f32
}

/// Width in pixels of `text` at `px_size`.
pub fn text_width(font: &Font, px_size: f32, text: &str) -> f32 {
    if px_size <= 0.0 {
        return 0.0;
    }
    let mut w = 0.0f32;
    for ch in text.chars() {
        w += font.advance_width(ch, px_size);
    }
    w
}

pub fn text_height(font: &Font, px_size: f32, text: &str) -> f32 {
    if px_size <= 0.0 {
        return 0.0;
    }
    let lines = text.split('\n').count().max(1) as f32;
    let lh = font
        .horizontal_line_metrics(px_size)
        .map(|m| m.new_line_size)
        .unwrap_or(px_size * 1.2);
    lines * lh
}

/// Resize a straight RGBA image to the given size.
pub fn resize_rgba(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    for y in 0..dh {
        let sy = (y * sh) / dh;
        for x in 0..dw {
            let sx = (x * sw) / dw;
            let si = (sy * sw + sx) * 4;
            let di = (y * dw + x) * 4;
            if si + 4 <= src.len() {
                out[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::layer_blend::BltMethod;

    fn rng(state: &mut u64) -> u32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        (x >> 16) as u32
    }

    #[test]
    fn valid_span_matches_bruteforce() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        for _ in 0..50000 {
            let len = (rng(&mut seed) % 12) as usize + 1;
            let f0 = (rng(&mut seed) % 100) as i64 - 50;
            let step = (rng(&mut seed) % 101) as i64 - 50;
            let lo = (rng(&mut seed) % 100) as i64 - 50;
            let hi = lo + (rng(&mut seed) % 150) as i64;
            let got = valid_span(f0, step, lo, hi, len);
            let mut first: Option<usize> = None;
            let mut last: Option<usize> = None;
            let mut count = 0usize;
            for dx in 0..len as i64 {
                let f = f0 + step * dx;
                if f >= lo && f <= hi {
                    if first.is_none() {
                        first = Some(dx as usize);
                    }
                    last = Some(dx as usize);
                    count += 1;
                }
            }
            let expect = match (first, last) {
                (Some(a), Some(b)) => {
                    assert_eq!(count, b - a + 1, "non-contiguous span");
                    Some((a, b))
                }
                _ => None,
            };
            assert_eq!(
                got, expect,
                "f0={} step={} lo={} hi={} len={}",
                f0, step, lo, hi, len
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stretch_blit_ref(
        dst: &mut [u8],
        dw: usize,
        dh: usize,
        drect: (i64, i64, i64, i64),
        dst_clip: Option<(i64, i64, i64, i64)>,
        src: &[u8],
        sw: usize,
        sh: usize,
        srect: (i64, i64, i64, i64),
        method: BltMethod,
        opacity: u32,
        stretch_type: i64,
        hda: bool,
    ) {
        let (dx, dy, dwid, dhei) = drect;
        let (sx, sy, swid, shei) = srect;
        if dwid <= 0 || dhei <= 0 || swid <= 0 || shei <= 0 || sw == 0 || sh == 0 {
            return;
        }
        let smode = sample_mode_of(stretch_type);
        let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
        let tx0 = dx.max(cx0.max(0));
        let tx1 = (dx + dwid).min(cx1.min(dw as i64));
        let ty0 = dy.max(cy0.max(0));
        let ty1 = (dy + dhei).min(cy1.min(dh as i64));
        if tx0 >= tx1 || ty0 >= ty1 {
            return;
        }
        let step_x = ((swid as i64) << 16) / dwid;
        let step_y = ((shei as i64) << 16) / dhei;
        let fx_row0 = ((sx as i64) << 16) + (tx0 - dx) * step_x;
        for ty in ty0..ty1 {
            let fy = ((sy as i64) << 16) + (ty - dy) * step_y;
            let mut fx = fx_row0;
            let dst_row = ty as usize * dw;
            for tx in tx0..tx1 {
                let px = match smode {
                    SampleMode::Nearest => sample_nearest_fixed(src, sw, sh, fx, fy),
                    SampleMode::Linear | SampleMode::AreaAvg => {
                        sample_bilinear_fixed(src, sw, sh, fx - 0x8000, fy - 0x8000)
                    }
                    _ => sample_kernel(
                        src,
                        sw,
                        sh,
                        fx as f64 / 65536.0 - 0.5,
                        fy as f64 / 65536.0 - 0.5,
                        smode,
                    ),
                };
                let di = (dst_row + tx as usize) * 4;
                if di + 4 <= dst.len() {
                    blend_sampled(dst, di, px, method, opacity, hda);
                }
                fx += step_x;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn affine_blit_ref(
        dst: &mut [u8],
        dw: usize,
        dh: usize,
        dst_clip: Option<(i64, i64, i64, i64)>,
        dst_bounds: (i64, i64, i64, i64),
        src: &[u8],
        sw: usize,
        sh: usize,
        srect: (i64, i64, i64, i64),
        mat: [f64; 6],
        method: BltMethod,
        opacity: u32,
        stretch_type: i64,
        clear: bool,
        hda: bool,
    ) {
        let (sx, sy, swid, shei) = srect;
        if sw == 0 || sh == 0 || swid <= 0 || shei <= 0 {
            return;
        }
        let [a, b, c, d, tx, ty] = mat;
        let det = a * d - b * c;
        if det.abs() < 1e-12 {
            return;
        }
        let smode = sample_mode_of(stretch_type);
        let (bx0, by0, bx1, by1) = dst_bounds;
        let corners = [
            (sx as f64, sy as f64),
            (sx as f64, sy as f64 + shei as f64),
            (sx as f64 + swid as f64, sy as f64),
            (sx as f64 + swid as f64, sy as f64 + shei as f64),
        ];
        let mut minx = f64::INFINITY;
        let mut maxx = f64::NEG_INFINITY;
        let mut miny = f64::INFINITY;
        let mut maxy = f64::NEG_INFINITY;
        for (px, py) in corners {
            let qx = a * px + c * py + tx;
            let qy = b * px + d * py + ty;
            minx = minx.min(qx);
            maxx = maxx.max(qx);
            miny = miny.min(qy);
            maxy = maxy.max(qy);
        }
        let rx0 = (minx.floor() as i64 - 1).max(bx0);
        let ry0 = (miny.floor() as i64 - 1).max(by0);
        let rx1 = (maxx.ceil() as i64 + 2).min(bx1);
        let ry1 = (maxy.ceil() as i64 + 2).min(by1);
        if clear {
            for y in ry0..ry1 {
                if y < 0 || y >= dh as i64 {
                    continue;
                }
                for x in rx0..rx1 {
                    if x < 0 || x >= dw as i64 {
                        continue;
                    }
                    let di = (y as usize * dw + x as usize) * 4;
                    if di + 4 <= dst.len() {
                        dst[di..di + 4].copy_from_slice(&[0, 0, 0, 0]);
                    }
                }
            }
        }
        let (cx0, cy0, cx1, cy1) = dst_clip.unwrap_or((0, 0, dw as i64, dh as i64));
        let inv = 1.0 / det;
        let px0 = rx0.max(cx0.max(0));
        let px1 = rx1.min(cx1.min(dw as i64));
        let py0 = ry0.max(cy0.max(0));
        let py1 = ry1.min(cy1.min(dh as i64));
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        let dsx = d * inv;
        let dsy = -b * inv;
        let step_x = (dsx * 65536.0).round() as i64;
        let step_y = (dsy * 65536.0).round() as i64;
        let lo_x = ((sx) << 16) - 0x8000;
        let hi_x = ((sx + swid) << 16) + 0x8000;
        let lo_y = ((sy) << 16) - 0x8000;
        let hi_y = ((sy + shei) << 16) + 0x8000;
        for py in py0..py1 {
            let qx0 = px0 as f64 + 0.5 - tx;
            let qy = py as f64 + 0.5 - ty;
            let srcx = (d * qx0 - c * qy) * inv;
            let srcy = (-b * qx0 + a * qy) * inv;
            let mut fx = (srcx * 65536.0).floor() as i64;
            let mut fy = (srcy * 65536.0).floor() as i64;
            let dst_row = py as usize * dw;
            for px in px0..px1 {
                if fx >= lo_x && fx <= hi_x && fy >= lo_y && fy <= hi_y {
                    let px_s = match smode {
                        SampleMode::Nearest => sample_nearest_fixed(src, sw, sh, fx, fy),
                        SampleMode::Linear | SampleMode::AreaAvg => {
                            sample_bilinear_fixed(src, sw, sh, fx - 0x8000, fy - 0x8000)
                        }
                        _ => sample_kernel(
                            src,
                            sw,
                            sh,
                            fx as f64 / 65536.0 - 0.5,
                            fy as f64 / 65536.0 - 0.5,
                            smode,
                        ),
                    };
                    let di = (dst_row + px as usize) * 4;
                    if di + 4 <= dst.len() {
                        blend_sampled(dst, di, px_s, method, opacity, hda);
                    }
                }
                fx += step_x;
                fy += step_y;
            }
        }
    }

    #[test]
    fn stretch_blit_fast_matches_scalar_reference() {
        let mut seed = 0xfeed_face_dead_beefu64;
        let (sw, sh) = (13usize, 9usize);
        let (dw, dh) = (24usize, 17usize);
        let src: Vec<u8> = (0..sw * sh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        let orig: Vec<u8> = (0..dw * dh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        let methods = [
            BltMethod::Copy,
            BltMethod::CopyOnAlpha,
            BltMethod::Alpha,
            BltMethod::AlphaOnAlpha,
            BltMethod::AddAlpha,
            BltMethod::Add,
            BltMethod::Sub,
            BltMethod::Mul,
            BltMethod::Screen,
            BltMethod::Darken,
            BltMethod::Lighten,
            BltMethod::PsNormal,
        ];
        let cases = [
            ((3i64, 2i64, 19i64, 13i64), (1i64, 0i64, 11i64, 8i64), 0i64),
            ((-2, 1, 30, 20), (0, 0, 13, 9), 1),
            ((0, 0, 24, 17), (2, 1, 9, 7), 2),
            ((4, 4, 9, 9), (1, 2, 10, 6), 3),
            ((5, -3, 15, 12), (0, 1, 12, 7), 6),
        ];
        for &(drect, srect, stype) in &cases {
            for &method in &methods {
                for &(op, hda) in &[(255u32, false), (255, true), (137, false), (137, true)] {
                    let mut got = orig.clone();
                    stretch_blit(
                        &mut got, dw, dh, drect, None, &src, sw, sh, srect, method, op, stype,
                        hda,
                    );
                    let mut want = orig.clone();
                    stretch_blit_ref(
                        &mut want, dw, dh, drect, None, &src, sw, sh, srect, method, op, stype,
                        hda,
                    );
                    assert_eq!(
                        got, want,
                        "drect={:?} srect={:?} stype={} method={:?} op={} hda={}",
                        drect, srect, stype, method, op, hda
                    );
                }
            }
        }
    }

    #[test]
    fn affine_blit_fast_matches_scalar_reference() {
        let mut seed = 0xabcd_ef01_2345_6789u64;
        let (sw, sh) = (11usize, 8usize);
        let (dw, dh) = (24usize, 17usize);
        let src: Vec<u8> = (0..sw * sh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        let orig: Vec<u8> = (0..dw * dh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        let methods = [
            BltMethod::Copy,
            BltMethod::CopyOnAlpha,
            BltMethod::Alpha,
            BltMethod::AlphaOnAlpha,
            BltMethod::AddAlpha,
            BltMethod::Add,
            BltMethod::Sub,
            BltMethod::Mul,
            BltMethod::PsNormal,
        ];
        let srect = (0i64, 0i64, sw as i64, sh as i64);
        let (ca, sa) = (0.8660254037844386, 0.5);
        let mats: [[f64; 6]; 5] = [
            [1.25, 0.0, 0.0, 1.25, 3.5, 2.25],
            [-1.1, 0.0, 0.0, 0.9, 20.0, 2.0],
            [0.75, 0.35, -0.35, 0.8, 8.0, 1.0],
            [ca * 0.8, sa * 0.8, -sa * 0.8, ca * 0.8, 6.0, 2.0],
            [0.9, 0.0, 0.2, 1.1, 4.0, 3.0],
        ];
        for &mat in &mats {
            for &(clip, clear) in &[
                (None, false),
                (Some((2i64, 1i64, 21i64, 15i64)), false),
                (Some((4i64, 2i64, 19i64, 16i64)), true),
            ] {
                for &method in &methods {
                    for &(op, hda, stype) in &[
                        (255u32, false, 0i64),
                        (255, true, 0),
                        (137, false, 0),
                        (255, false, 1),
                    ] {
                        let mut got = orig.clone();
                        affine_blit(
                            &mut got, dw, dh, clip, (0, 0, dw as i64, dh as i64), &src, sw, sh,
                            srect, mat, method, op, stype, clear, hda,
                        );
                        let mut want = orig.clone();
                        affine_blit_ref(
                            &mut want, dw, dh, clip, (0, 0, dw as i64, dh as i64), &src, sw, sh,
                            srect, mat, method, op, stype, clear, hda,
                        );
                        assert_eq!(
                            got, want,
                            "mat={:?} clip={:?} clear={} method={:?} op={} hda={} stype={}",
                            mat, clip, clear, method, op, hda, stype
                        );
                    }
                }
            }
        }
    }
}

/// Letterbox-scale an RGBA frame (straight alpha) directly into an RGBA8
/// buffer (R, G, B, 255), without the intermediate 0x00RRGGBB buffer.
pub fn present_scale_rgba(dst: &mut [u8], dw: u32, dh: u32, src: &[u8], sw: u32, sh: u32) {
    for p in dst.chunks_exact_mut(4) {
        p[0] = 0;
        p[1] = 0;
        p[2] = 0;
        p[3] = 255;
    }
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    if src.len() < (sw as usize) * (sh as usize) * 4
        || dst.len() < (dw as usize) * (dh as usize) * 4
    {
        return;
    }
    let bw = dw as f64;
    let bh = dh as f64;
    let swf = sw as f64;
    let shf = sh as f64;
    let scale = (bw / swf).min(bh / shf);
    if scale <= 0.0 {
        return;
    }
    let exact_w = swf * scale;
    let exact_h = shf * scale;
    let xpos = ((bw - exact_w) * 0.5) as i64;
    let ypos = ((bh - exact_h) * 0.5) as i64;
    let rw = exact_w as i64;
    let rh = exact_h as i64;
    if rw <= 0 || rh <= 0 {
        return;
    }
    if rw == sw as i64 && rh == sh as i64 && xpos == 0 && ypos == 0 {
        let total = (sw as usize) * (sh as usize) * 4;
        dst[..total].copy_from_slice(&src[..total]);
        for p in dst[..total].chunks_exact_mut(4) {
            p[3] = 255;
        }
        return;
    }
    let sw_i = sw as i64;
    let sh_i = sh as i64;
    let inv_w = swf / rw as f64;
    let inv_h = shf / rh as f64;
    for ty in 0..rh {
        let py = ypos + ty;
        if py < 0 || py >= dh as i64 {
            continue;
        }
        let sy = (ty as f64 + 0.5) * inv_h - 0.5;
        let y0f = sy.floor();
        let fy = (sy - y0f) as f32;
        let y0 = (y0f as i64).clamp(0, sh_i - 1) as usize;
        let y1 = ((y0f as i64) + 1).clamp(0, sh_i - 1) as usize;
        let row0 = y0 * sw as usize * 4;
        let row1 = y1 * sw as usize * 4;
        let dst_row = py as usize * dw as usize;
        for tx in 0..rw {
            let px = xpos + tx;
            if px < 0 || px >= dw as i64 {
                continue;
            }
            let sx = (tx as f64 + 0.5) * inv_w - 0.5;
            let x0f = sx.floor();
            let fx = (sx - x0f) as f32;
            let x0 = (x0f as i64).clamp(0, sw_i - 1) as usize;
            let x1 = ((x0f as i64) + 1).clamp(0, sw_i - 1) as usize;
            let i00 = row0 + x0 * 4;
            let i10 = row0 + x1 * 4;
            let i01 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;
            let o = (dst_row + px as usize) * 4;
            for c in 0..3 {
                let v = src[i00 + c] as f32 * w00
                    + src[i10 + c] as f32 * w10
                    + src[i01 + c] as f32 * w01
                    + src[i11 + c] as f32 * w11;
                dst[o + c] = (v.round().clamp(0.0, 255.0)) as u8;
            }
            dst[o + 3] = 255;
        }
    }
}

/// Letterbox-scale an RGBA frame (straight alpha) into `dst` 0x00RRGGBB pixels.
pub fn present_scale(dst: &mut [u32], dw: u32, dh: u32, src: &[u8], sw: u32, sh: u32) {
    for p in dst.iter_mut() {
        *p = 0;
    }
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    if src.len() < (sw as usize) * (sh as usize) * 4 {
        return;
    }
    let bw = dw as f64;
    let bh = dh as f64;
    let swf = sw as f64;
    let shf = sh as f64;
    let scale = (bw / swf).min(bh / shf);
    if scale <= 0.0 {
        return;
    }
    let exact_w = swf * scale;
    let exact_h = shf * scale;
    let xpos = ((bw - exact_w) * 0.5) as i64;
    let ypos = ((bh - exact_h) * 0.5) as i64;
    let rw = exact_w as i64;
    let rh = exact_h as i64;
    if rw <= 0 || rh <= 0 {
        return;
    }
    if rw == sw as i64 && rh == sh as i64 && xpos == 0 && ypos == 0 {
        for y in 0..sh as usize {
            let srow = y * sw as usize * 4;
            let drow = y * dw as usize;
            for x in 0..sw as usize {
                let p = srow + x * 4;
                dst[drow + x] = ((src[p] as u32) << 16)
                    | ((src[p + 1] as u32) << 8)
                    | (src[p + 2] as u32);
            }
        }
        return;
    }
    let sw_i = sw as i64;
    let sh_i = sh as i64;
    let inv_w = swf / rw as f64;
    let inv_h = shf / rh as f64;
    for ty in 0..rh {
        let py = ypos + ty;
        if py < 0 || py >= dh as i64 {
            continue;
        }
        let sy = (ty as f64 + 0.5) * inv_h - 0.5;
        let y0f = sy.floor();
        let fy = (sy - y0f) as f32;
        let y0 = (y0f as i64).clamp(0, sh_i - 1) as usize;
        let y1 = ((y0f as i64) + 1).clamp(0, sh_i - 1) as usize;
        let row0 = y0 * sw as usize * 4;
        let row1 = y1 * sw as usize * 4;
        let dst_row = py as usize * dw as usize;
        for tx in 0..rw {
            let px = xpos + tx;
            if px < 0 || px >= dw as i64 {
                continue;
            }
            let sx = (tx as f64 + 0.5) * inv_w - 0.5;
            let x0f = sx.floor();
            let fx = (sx - x0f) as f32;
            let x0 = (x0f as i64).clamp(0, sw_i - 1) as usize;
            let x1 = ((x0f as i64) + 1).clamp(0, sw_i - 1) as usize;
            let i00 = row0 + x0 * 4;
            let i10 = row0 + x1 * 4;
            let i01 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;
            let mut rgb = [0u32; 3];
            for c in 0..3 {
                let v = src[i00 + c] as f32 * w00
                    + src[i10 + c] as f32 * w10
                    + src[i01 + c] as f32 * w01
                    + src[i11 + c] as f32 * w11;
                rgb[c] = (v.round().clamp(0.0, 255.0)) as u32;
            }
            dst[dst_row + px as usize] = (rgb[0] << 16) | (rgb[1] << 8) | rgb[2];
        }
    }
}
