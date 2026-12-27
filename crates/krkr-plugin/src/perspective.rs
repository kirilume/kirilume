//! `perspective.dll` plugin: `Layer.perspectiveCopy`, ported from
//! `plugins/LayerExPerspective.cpp` and the reference software
//! `OperatePerspective` / `WarpPerspectiveRGBA` / `PerspectiveAlphaBlend_a`
//! path.

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn arg_real(args: &[Value], idx: usize) -> f64 {
    tjs2::ops::to_real(args.get(idx).unwrap_or(&Value::Void))
}

fn get_perspective_transform(
    src_x: &[f64; 4],
    src_y: &[f64; 4],
    dst_x: &[f64; 4],
    dst_y: &[f64; 4],
) -> Option<[f64; 8]> {
    let mut m = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let r = i * 2;
        m[r][0] = src_x[i];
        m[r][1] = src_y[i];
        m[r][2] = 1.0;
        m[r][3] = 0.0;
        m[r][4] = 0.0;
        m[r][5] = 0.0;
        m[r][6] = -src_x[i] * dst_x[i];
        m[r][7] = -src_y[i] * dst_x[i];
        m[r][8] = dst_x[i];
        m[r + 1][0] = 0.0;
        m[r + 1][1] = 0.0;
        m[r + 1][2] = 0.0;
        m[r + 1][3] = src_x[i];
        m[r + 1][4] = src_y[i];
        m[r + 1][5] = 1.0;
        m[r + 1][6] = -src_x[i] * dst_y[i];
        m[r + 1][7] = -src_y[i] * dst_y[i];
        m[r + 1][8] = dst_y[i];
    }
    for col in 0..8 {
        let mut max_row = col;
        let mut max_val = m[col][col].abs();
        for row in (col + 1)..8 {
            let v = m[row][col].abs();
            if v > max_val {
                max_val = v;
                max_row = row;
            }
        }
        if max_val < 1e-15 {
            return None;
        }
        if max_row != col {
            m.swap(col, max_row);
        }
        for row in (col + 1)..8 {
            let factor = m[row][col] / m[col][col];
            for j in col..=8 {
                m[row][j] -= factor * m[col][j];
            }
        }
    }
    let mut mat8 = [0.0f64; 8];
    for row in (0..8).rev() {
        let mut sum = m[row][8];
        for j in (row + 1)..8 {
            sum -= m[row][j] * mat8[j];
        }
        mat8[row] = sum / m[row][row];
    }
    Some(mat8)
}

#[inline]
fn sample_nearest(src: &[u8], sw: usize, sh: usize, sx: f32, sy: f32) -> [u8; 4] {
    let mut ix = (sx + 0.5f32) as i32;
    let mut iy = (sy + 0.5f32) as i32;
    ix = ix.clamp(0, sw as i32 - 1);
    iy = iy.clamp(0, sh as i32 - 1);
    let o = ((iy as usize) * sw + ix as usize) * 4;
    [src[o], src[o + 1], src[o + 2], src[o + 3]]
}

#[inline]
fn sat_add_u32(a: u32, b: u32) -> u32 {
    let tmp = ((a & b) + (((a ^ b) >> 1) & 0x7f7f_7f7f)) & 0x8080_8080;
    let tmp = (tmp << 1) - (tmp >> 7);
    (a + b - tmp) | tmp
}

/// Reference `TVPAlphaBlend_a` (premultiplied additive alpha blend) on two
/// packed 0xAARRGGBB pixels.
#[inline]
fn alpha_blend_premul(d: u32, s: u32) -> u32 {
    let src_a = s >> 24;
    let src_color = s & 0x00ff_ffff;
    let premul = ((((src_color & 0x00ff_00ff) * src_a) >> 8) & 0x00ff_00ff)
        | ((((src_color & 0x0000_ff00) * src_a) >> 8) & 0x0000_ff00);
    let s_premul = premul | (src_a << 24);
    let da0 = d >> 24;
    let sa = s_premul >> 24;
    let mut da = da0 + sa - ((da0 * sa) >> 8);
    da -= da >> 8;
    let sa_inv = sa ^ 0xff;
    let sc = s_premul & 0x00ff_ffff;
    let scaled_d = ((((d & 0x00ff_00ff) * sa_inv) >> 8) & 0x00ff_00ff)
        | ((((d & 0x0000_ff00) * sa_inv) >> 8) & 0x0000_ff00);
    let color = sat_add_u32(scaled_d, sc) & 0x00ff_ffff;
    (da << 24) | color
}

fn pack_rgba(px: [u8; 4]) -> u32 {
    ((px[3] as u32) << 24) | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32
}

fn unpack_rgba(v: u32) -> [u8; 4] {
    [
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
        ((v >> 24) & 0xff) as u8,
    ]
}

fn perspective_copy(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 13 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let src_id = args[0]
        .as_object()
        .ok_or_else(|| TjsThrow::error("Please specify Layer."))?;
    if vm.native_state::<LayerState>(src_id).is_err() {
        return Err(TjsThrow::error("Please specify Layer."));
    }
    let g_x1 = arg_real(args, 1);
    let g_y1 = arg_real(args, 2);
    let g_x2 = g_x1 + arg_real(args, 3);
    let g_y2 = g_y1 + arg_real(args, 4);
    let dst_tl = (arg_real(args, 5), arg_real(args, 6));
    let dst_tr = (arg_real(args, 7), arg_real(args, 8));
    let dst_lb = (arg_real(args, 9), arg_real(args, 10));
    let dst_rb = (arg_real(args, 11), arg_real(args, 12));
    let dst_pts = [dst_tl, dst_tr, dst_lb, dst_rb];

    let (diw, dih) = {
        let st = vm.native_state::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("dest must be Layer."));
        }
        (st.image_width, st.image_height)
    };
    let (siw, sih, src_px) = {
        let st = vm.native_state::<LayerState>(src_id)?;
        let w = st.image_width;
        let h = st.image_height;
        if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
            return Err(TjsThrow::error("source must be Layer."));
        }
        (w, h, st.pixels.clone())
    };

    let mut left = diw;
    let mut top = dih;
    let mut right = 0i64;
    let mut bottom = 0i64;
    for &(px, py) in &dst_pts {
        if (left as f64) > px {
            left = px as i64;
        }
        if (top as f64) > py {
            top = py as i64;
        }
        if (right as f64) < px {
            right = px as i64;
        }
        if (bottom as f64) < py {
            bottom = py as i64;
        }
    }
    if left < 0 {
        left = 0;
    }
    if top < 0 {
        top = 0;
    }
    if right > diw {
        right = diw;
    }
    if bottom > dih {
        bottom = dih;
    }
    if right <= left || bottom <= top {
        return Ok(Value::Void);
    }
    let dst_w = (right - left) as usize;
    let dst_h = (bottom - top) as usize;

    let src_x = [g_x1, g_x2 + 1.0, g_x2 + 1.0, g_x1];
    let src_y = [g_y1, g_y1, g_y2 + 1.0, g_y2 + 1.0];
    let dst_x = [
        dst_tl.0 - left as f64,
        dst_tr.0 - left as f64,
        dst_rb.0 - left as f64,
        dst_lb.0 - left as f64,
    ];
    let dst_y = [
        dst_tl.1 - top as f64,
        dst_tr.1 - top as f64,
        dst_rb.1 - top as f64,
        dst_lb.1 - top as f64,
    ];
    let Some(mat) = get_perspective_transform(&src_x, &src_y, &dst_x, &dst_y) else {
        return Ok(Value::Void);
    };
    let (a, b, c) = (mat[0], mat[1], mat[2]);
    let (d, e, f) = (mat[3], mat[4], mat[5]);
    let (g, h) = (mat[6], mat[7]);
    let det = a * (e - f * h) - b * (d - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-15 {
        return Ok(Value::Void);
    }
    let inv_det = 1.0 / det;
    let inv_a = (e - f * h) * inv_det;
    let inv_b = (c * h - b) * inv_det;
    let inv_c = (b * f - c * e) * inv_det;
    let inv_d = (f * g - d) * inv_det;
    let inv_e = (a - c * g) * inv_det;
    let inv_f = (c * d - a * f) * inv_det;
    let inv_g = (d * h - e * g) * inv_det;
    let inv_h = (b * g - a * h) * inv_det;
    let inv_i = (a * e - b * d) * inv_det;

    let mut temp = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        for x in 0..dst_w {
            let cx = x as f64 + 0.5;
            let cy = y as f64 + 0.5;
            let denom = inv_g * cx + inv_h * cy + inv_i;
            let o = (y * dst_w + x) * 4;
            if denom.abs() < 1e-12 {
                continue;
            }
            let sx = ((inv_a * cx + inv_b * cy + inv_c) / denom) as f32;
            let sy = ((inv_d * cx + inv_e * cy + inv_f) / denom) as f32;
            if sx < 0.5f32 || sx >= siw as f32 - 0.5f32 || sy < 0.5f32 || sy >= sih as f32 - 0.5f32 {
                continue;
            }
            let px = sample_nearest(&src_px, siw as usize, sih as usize, sx, sy);
            temp[o..o + 4].copy_from_slice(&px);
        }
    }

    {
        let mut dst = vm.native_state_mut::<LayerState>(this)?;
        if dst.pixels.len() < (diw * dih * 4) as usize {
            return Err(TjsThrow::error("dest must be Layer."));
        }
        for y in 0..dst_h {
            let ty = top as usize + y;
            if ty >= dih as usize {
                continue;
            }
            for x in 0..dst_w {
                let tx = left as usize + x;
                if tx >= diw as usize {
                    continue;
                }
                let to = (y * dst_w + x) * 4;
                let src_pix = [temp[to], temp[to + 1], temp[to + 2], temp[to + 3]];
                let di = (ty * diw as usize + tx) * 4;
                let dpix = [
                    dst.pixels[di],
                    dst.pixels[di + 1],
                    dst.pixels[di + 2],
                    dst.pixels[di + 3],
                ];
                let out = alpha_blend_premul(pack_rgba(dpix), pack_rgba(src_pix));
                dst.pixels[di..di + 4].copy_from_slice(&unpack_rgba(out));
            }
        }
        dst.touch_image();
    }
    let _ = vm.call_method(Value::Object(this), "update", Vec::new());
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

static LAYER_MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "perspectiveCopy",
    flags: MemberFlags::NONE,
    kind: NativeMemberKind::Method(perspective_copy),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", LAYER_MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "perspective.dll",
    register,
    unregister: None,
};
