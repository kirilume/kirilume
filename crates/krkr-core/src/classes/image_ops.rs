//! Shared pixel operations used by Layer, Bitmap and ImageFunction.

use crate::render;

pub type Clip = (i64, i64, i64, i64);

pub fn clip_or(w: i64, h: i64, clip: Option<Clip>) -> Clip {
    match clip {
        Some((l, t, r, b)) => (l.max(0), t.max(0), r.min(w), b.min(h)),
        None => (0, 0, w, h),
    }
}

/// Map Windows system colour identifiers (0x80xxxxxx) to RGB.
pub fn sys_color(idx: u32) -> u32 {
    match idx & 0xff {
        0 => 0xc0c0c0,
        1 => 0x808080,
        2 => 0x800000,
        3 => 0x808080,
        4 => 0xf0f0f0,
        5 => 0xffffff, // clWindow
        6 => 0x646464,
        7 => 0x000000,
        8 => 0x000000, // clWindowText
        9 => 0xffffff,
        10 => 0xd4d0c8,
        11 => 0xd4d0c8,
        12 => 0x808080,
        13 => 0x3399ff, // clHighlight
        14 => 0xffffff,
        15 => 0xf0f0f0, // clBtnFace
        16 => 0x000000,
        17 => 0xa0a0a0,
        18 => 0x808080,
        19 => 0xffffff,
        20 => 0x000000,
        21 => 0x000000,
        22 => 0xd4d0c8,
        23 => 0x404040,
        24 => 0xffffff,
        25 => 0x000000,
        26 => 0xffffe1,
        27 => 0x0000ff,
        28 => 0x99b4d1,
        29 => 0xd4d0c8,
        30 => 0x3399ff,
        31 => 0xf0f0f0,
        _ => 0x000000,
    }
}

/// Convert a TJS colour identifier to RGB (0xRRGGBB).
pub fn actual_color(color: u32) -> u32 {
    if (color & 0xff000000) == 0x80000000 {
        sys_color(color & 0xff)
    } else {
        color & 0xffffff
    }
}

#[inline]
pub fn rgb_bytes(rgb: u32) -> [u8; 3] {
    [
        ((rgb >> 16) & 0xFF) as u8,
        ((rgb >> 8) & 0xFF) as u8,
        (rgb & 0xFF) as u8,
    ]
}

/// Fill a rectangle with raw ARGB (opaque copy, as Layer.fillRect / Bitmap clear).
#[allow(clippy::too_many_arguments)]
pub fn fill_rect_argb(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<Clip>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    argb: u32,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(w, h, clip);
    let x0 = x.max(cx0);
    let y0 = y.max(cy0);
    let x1 = (x + rw).min(cx1);
    let y1 = (y + rh).min(cy1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rgb = actual_color(argb & 0x00ffffff);
    let [r, g, b] = rgb_bytes(rgb);
    let a = ((argb >> 24) & 0xFF) as u8;
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = ((py * w + pxx) * 4) as usize;
            if i + 4 <= px.len() {
                px[i] = r;
                px[i + 1] = g;
                px[i + 2] = b;
                px[i + 3] = a;
            }
        }
    }
}

/// Fill a rectangle with a constant colour + opacity over alpha (FillColorOnAlpha).
#[allow(clippy::too_many_arguments)]
pub fn fill_color_alpha(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<Clip>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    color: u32,
    opacity: i64,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(w, h, clip);
    let x0 = x.max(cx0);
    let y0 = y.max(cy0);
    let x1 = (x + rw).min(cx1);
    let y1 = (y + rh).min(cy1);
    if x0 >= x1 || y0 >= y1 || opacity <= 0 {
        return;
    }
    let [r, g, b] = rgb_bytes(actual_color(color));
    let a = opacity.min(255) as u8;
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = ((py * w + pxx) * 4) as usize;
            if i + 4 <= px.len() {
                render::blend_pixel(&mut px[i..i + 4], [r, g, b, a], 255, 2);
            }
        }
    }
}

/// Remove opacity (negative opacity in ColorRect): reduce alpha by amount.
#[allow(clippy::too_many_arguments)]
pub fn remove_const_opacity(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<Clip>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    amount: i64,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(w, h, clip);
    let x0 = x.max(cx0);
    let y0 = y.max(cy0);
    let x1 = (x + rw).min(cx1);
    let y1 = (y + rh).min(cy1);
    let keep = (255 - amount.clamp(0, 255)) as u32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = ((py * w + pxx) * 4 + 3) as usize;
            if i < px.len() {
                px[i] = ((px[i] as u32 * keep) / 255) as u8;
            }
        }
    }
}

/// Copy a raw rectangle (main + mask, no blending) clipped to the destination.
#[allow(clippy::too_many_arguments)]
pub fn copy_rect_raw(
    dst: &mut [u8],
    dw: i64,
    dh: i64,
    clip: Option<Clip>,
    dx: i64,
    dy: i64,
    src: &[u8],
    sw: i64,
    sh: i64,
    sx: i64,
    sy: i64,
    cw: i64,
    ch: i64,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(dw, dh, clip);
    let x0 = dx.max(cx0);
    let y0 = dy.max(cy0);
    let x1 = (dx + cw).min(cx1);
    let y1 = (dy + ch).min(cy1);
    if x0 >= x1 || y0 >= y1 || sw <= 0 || sh <= 0 {
        return;
    }
    for ty in y0..y1 {
        let syy = sy + (ty - dy);
        if syy < 0 || syy >= sh {
            continue;
        }
        for tx in x0..x1 {
            let sxx = sx + (tx - dx);
            if sxx < 0 || sxx >= sw {
                continue;
            }
            let si = ((syy * sw + sxx) * 4) as usize;
            let di = ((ty * dw + tx) * 4) as usize;
            if si + 4 <= src.len() && di + 4 <= dst.len() {
                dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
    }
}

/// Operate (blend with a draw-face-aware blt method) a source rectangle onto
/// the destination.
#[allow(clippy::too_many_arguments)]
pub fn operate_rect(
    dst: &mut [u8],
    dw: i64,
    dh: i64,
    clip: Option<Clip>,
    dx: i64,
    dy: i64,
    src: &[u8],
    sw: i64,
    sh: i64,
    sx: i64,
    sy: i64,
    cw: i64,
    ch: i64,
    method: crate::render::layer_blend::BltMethod,
    opacity: i64,
    hda: bool,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(dw, dh, clip);
    if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
        return;
    }
    crate::render::layer_blend::blt_rect(
        dst,
        dw as usize,
        dh as usize,
        Some((cx0, cy0, cx1, cy1)),
        dx,
        dy,
        src,
        sw as usize,
        sh as usize,
        sx,
        sy,
        cw,
        ch,
        method,
        opacity.clamp(0, 255) as u32,
        hda,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn stretch_rect(
    dst: &mut [u8],
    dw: i64,
    dh: i64,
    clip: Option<Clip>,
    drect: (i64, i64, i64, i64),
    src: &[u8],
    sw: i64,
    sh: i64,
    srect: (i64, i64, i64, i64),
    method: crate::render::layer_blend::BltMethod,
    opacity: i64,
    stretch_type: i64,
    hda: bool,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(dw, dh, clip);
    render::stretch_blit(
        dst,
        dw.max(0) as usize,
        dh.max(0) as usize,
        drect,
        Some((cx0, cy0, cx1, cy1)),
        src,
        sw.max(0) as usize,
        sh.max(0) as usize,
        srect,
        method,
        opacity.clamp(0, 255) as u32,
        stretch_type,
        hda,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn affine_rect(
    dst: &mut [u8],
    dw: i64,
    dh: i64,
    clip: Option<Clip>,
    bounds: (i64, i64, i64, i64),
    src: &[u8],
    sw: i64,
    sh: i64,
    srect: (i64, i64, i64, i64),
    mat: [f64; 6],
    method: crate::render::layer_blend::BltMethod,
    opacity: i64,
    stretch_type: i64,
    clear: bool,
    hda: bool,
) {
    let (cx0, cy0, cx1, cy1) = clip_or(dw, dh, clip);
    render::affine_blit(
        dst,
        dw.max(0) as usize,
        dh.max(0) as usize,
        Some((cx0, cy0, cx1, cy1)),
        bounds,
        src,
        sw.max(0) as usize,
        sh.max(0) as usize,
        srect,
        mat,
        method,
        opacity.clamp(0, 255) as u32,
        stretch_type,
        clear,
        hda,
    );
}

pub fn box_blur(px: &mut [u8], iw: usize, ih: usize, hx: i64, hy: i64) {
    if iw == 0 || ih == 0 || (hx <= 0 && hy <= 0) {
        return;
    }
    let src = px.to_vec();
    let mut tmp = vec![0u8; src.len()];
    if hx > 0 {
        for y in 0..ih {
            for x in 0..iw {
                let x0 = (x as i64 - hx).max(0) as usize;
                let x1 = (x as i64 + hx).min(iw as i64 - 1) as usize;
                let mut acc = [0u32; 4];
                for xx in x0..=x1 {
                    let i = (y * iw + xx) * 4;
                    for c in 0..4 {
                        acc[c] += src[i + c] as u32;
                    }
                }
                let n = (x1 - x0 + 1) as u32;
                let di = (y * iw + x) * 4;
                for c in 0..4 {
                    tmp[di + c] = (acc[c] / n) as u8;
                }
            }
        }
    } else {
        tmp.copy_from_slice(&src);
    }
    if hy > 0 {
        for y in 0..ih {
            let y0 = (y as i64 - hy).max(0) as usize;
            let y1 = (y as i64 + hy).min(ih as i64 - 1) as usize;
            for x in 0..iw {
                let mut acc = [0u32; 4];
                for yy in y0..=y1 {
                    let i = (yy * iw + x) * 4;
                    for c in 0..4 {
                        acc[c] += tmp[i + c] as u32;
                    }
                }
                let n = (y1 - y0 + 1) as u32;
                let di = (y * iw + x) * 4;
                for c in 0..4 {
                    px[di + c] = (acc[c] / n) as u8;
                }
            }
        }
    } else {
        px.copy_from_slice(&tmp);
    }
}

pub fn adjust_gamma(
    px: &mut [u8],
    w: usize,
    h: usize,
    r: (f64, f64, f64),
    g: (f64, f64, f64),
    b: (f64, f64, f64),
) {
    let _ = (w, h);
    let build = |(gamma, floor, ceil): (f64, f64, f64)| -> [u8; 256] {
        let mut lut = [0u8; 256];
        let g = if gamma.abs() < 1e-6 { 1.0 } else { gamma };
        let range = (ceil - floor).max(1e-9);
        for i in 0..256 {
            let v = i as f64;
            let out = if v <= floor {
                0.0
            } else if v >= ceil {
                255.0
            } else {
                255.0 * ((v - floor) / range).powf(1.0 / g)
            };
            lut[i] = out.round().clamp(0.0, 255.0) as u8;
        }
        lut
    };
    let lr = build(r);
    let lg = build(g);
    let lb = build(b);
    for p in px.chunks_exact_mut(4) {
        p[0] = lr[p[0] as usize];
        p[1] = lg[p[1] as usize];
        p[2] = lb[p[2] as usize];
    }
}

pub fn grayscale(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let lum = ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
        p[0] = lum;
        p[1] = lum;
        p[2] = lum;
    }
}

pub fn flip_lr(px: &mut [u8], iw: usize, ih: usize) {
    if iw == 0 || ih == 0 {
        return;
    }
    for y in 0..ih {
        for x in 0..iw / 2 {
            let a = (y * iw + x) * 4;
            let b = (y * iw + (iw - 1 - x)) * 4;
            for c in 0..4 {
                px.swap(a + c, b + c);
            }
        }
    }
}

pub fn flip_ud(px: &mut [u8], iw: usize, ih: usize) {
    if iw == 0 || ih == 0 {
        return;
    }
    for y in 0..ih / 2 {
        for x in 0..iw {
            let a = (y * iw + x) * 4;
            let b = ((ih - 1 - y) * iw + x) * 4;
            for c in 0..4 {
                px.swap(a + c, b + c);
            }
        }
    }
}

/// Nine-patch copy (returns margin rect if applied).
pub fn copy9patch(dst: &mut [u8], dw: i64, dh: i64, src: &[u8], sw: i64, sh: i64) -> Option<(i64, i64, i64, i64)> {
    if sw < 11 || sh < 11 || dw < sw - 2 || dh < sh - 2 || sw <= 0 || sh <= 0 {
        return None;
    }
    let alpha_at = |x: i64, y: i64| -> u8 {
        let i = ((y * sw + x) * 4 + 3) as usize;
        src.get(i).copied().unwrap_or(0)
    };
    let mut margin = (-1i64, -1i64, -1i64, -1i64);
    for x in 1..sw - 1 {
        if margin.0 == -1 && alpha_at(x, sh - 1) == 0xff {
            margin.0 = x - 1;
        } else if margin.0 != -1 && margin.2 == -1 && alpha_at(x, sh - 1) == 0 {
            margin.2 = sw - x - 1;
        }
        if margin.0 != -1 && margin.2 != -1 {
            break;
        }
    }
    for y in 1..sh - 1 {
        if margin.1 == -1 && alpha_at(sw - 1, y) == 0xff {
            margin.1 = y - 1;
        } else if margin.1 != -1 && margin.3 == -1 && alpha_at(sw - 1, y) == 0 {
            margin.3 = sh - y - 1;
        }
        if margin.1 != -1 && margin.3 != -1 {
            break;
        }
    }
    let (ml, mt, mr, mb) = (margin.0.max(0), margin.1.max(0), margin.2.max(0), margin.3.max(0));
    if ml + mr >= sw || mt + mb >= sh {
        return None;
    }
    // Copy the four corners raw.
    copy_rect_raw(dst, dw, dh, None, 0, 0, src, sw, sh, 0, 0, ml, mt);
    copy_rect_raw(dst, dw, dh, None, dw - mr, 0, src, sw, sh, sw - mr, 0, mr, mt);
    copy_rect_raw(dst, dw, dh, None, 0, dh - mb, src, sw, sh, 0, sh - mb, ml, mb);
    copy_rect_raw(dst, dw, dh, None, dw - mr, dh - mb, src, sw, sh, sw - mr, sh - mb, mr, mb);
    // Stretch edges and centre.
    let sw_mid = sw - ml - mr;
    let sh_mid = sh - mt - mb;
    let dst_mw = dw - ml - mr;
    let dst_mh = dh - mt - mb;
    if dst_mw > 0 {
        stretch_rect(dst, dw, dh, None, (ml, 0, dst_mw, mt), src, sw, sh, (ml, 0, sw_mid, mt), crate::render::layer_blend::BltMethod::Copy, 255, 0, false);
        stretch_rect(dst, dw, dh, None, (ml, dh - mb, dst_mw, mb), src, sw, sh, (ml, sh - mb, sw_mid, mb), crate::render::layer_blend::BltMethod::Copy, 255, 0, false);
    }
    if dst_mh > 0 {
        stretch_rect(dst, dw, dh, None, (0, mt, ml, dst_mh), src, sw, sh, (0, mt, ml, sh_mid), crate::render::layer_blend::BltMethod::Copy, 255, 0, false);
        stretch_rect(dst, dw, dh, None, (dw - mr, mt, mr, dst_mh), src, sw, sh, (sw - mr, mt, mr, sh_mid), crate::render::layer_blend::BltMethod::Copy, 255, 0, false);
    }
    if dst_mw > 0 && dst_mh > 0 {
        stretch_rect(dst, dw, dh, None, (ml, mt, dst_mw, dst_mh), src, sw, sh, (ml, mt, sw_mid, sh_mid), crate::render::layer_blend::BltMethod::Copy, 255, 0, false);
    }
    Some(margin)
}
