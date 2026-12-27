//! `shrinkCopy.dll` plugin: `Layer.shrinkCopy` (area-average downscale) and
//! `Layer.shrinkCopyFast` (integer-factor box downscale).

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn arg_int(args: &[Value], idx: usize) -> i64 {
    tjs2::ops::to_integer(args.get(idx).unwrap_or(&Value::Void))
}

fn arg_real(args: &[Value], idx: usize) -> f64 {
    tjs2::ops::to_real(args.get(idx).unwrap_or(&Value::Void))
}

fn layer_snapshot(vm: &Vm, obj: &Value) -> Option<(i64, i64, Vec<u8>)> {
    let id = obj.as_object()?;
    let st = vm.native_state::<LayerState>(id).ok()?;
    let w = st.image_width;
    let h = st.image_height;
    if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
        return None;
    }
    Some((w, h, st.pixels.clone()))
}

fn mark_dirty(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

#[derive(Clone, Copy, Default)]
struct AvgInfo {
    offset: i64,
    step: i64,
    ta: i64,
    tc: i64,
    ba: i64,
    bc: i64,
    total: i64,
}

struct AvgWork {
    unit: i64,
    max: f64,
    ratio: f64,
    diff: f64,
    stop: i64,
    ofmul: i64,
}

#[inline]
fn rto_l(r: f64) -> i64 {
    r as i64
}

fn set_avg_info(wk: &AvgWork, tbl: &mut AvgInfo, pos: i64) {
    let unit = wk.unit;
    let r1 = (pos as f64 - wk.diff) * wk.ratio;
    let r2 = wk.ratio + r1;
    let t1 = rto_l(r1);
    let t2 = rto_l(r2);
    tbl.offset = (wk.stop + t1 + 1) * wk.ofmul;
    let ta = unit - rto_l((r1 - t1 as f64) * unit as f64);
    let ba = rto_l((r2 - t2 as f64) * unit as f64);
    tbl.ta = ta;
    tbl.tc = ta;
    tbl.ba = ba;
    tbl.bc = ba;
    tbl.step = t2 - t1 - 1;
    tbl.total = ta + ba + tbl.step * unit;
}

fn set_avg_info_edge(wk: &AvgWork, tbl: &mut AvgInfo, pos: i64) {
    let unit = wk.unit;
    let r1 = (pos as f64 - wk.diff) * wk.ratio;
    let r2 = wk.ratio + r1;
    let f1 = r1.max(0.0);
    let f2 = r2.min(wk.max);
    let t1 = rto_l(r1);
    let t2 = rto_l(r2);
    let u1 = rto_l(f1);
    let u2 = rto_l(f2);
    tbl.offset = (wk.stop + u1 + 1) * wk.ofmul;
    let tc = unit - rto_l((r1 - t1 as f64) * unit as f64);
    let bc = rto_l((r2 - t2 as f64) * unit as f64);
    tbl.tc = tc;
    tbl.bc = bc;
    tbl.total = tc + bc + (t2 - t1 - 1) * unit;
    tbl.ta = unit - rto_l((f1 - u1 as f64) * unit as f64);
    tbl.ba = rto_l((f2 - u2 as f64) * unit as f64);
    tbl.step = u2 - u1 - 1;
}

fn make_avg_table(
    tbl: &mut [AvgInfo],
    is_horz: bool,
    ds: i64,
    de: i64,
    s_left: i64,
    s_size: i64,
    d_pos: f64,
    d_size: f64,
    d_int: i64,
    spch: i64,
) -> i64 {
    let (pos0, end, max, ratio, diff, stop, ofmul) = if is_horz {
        (
            ds,
            de - 1,
            s_size as f64,
            s_size as f64 / d_size,
            d_pos - d_int as f64,
            s_left,
            4i64,
        )
    } else {
        (
            ds,
            de - 1,
            s_size as f64,
            s_size as f64 / d_size,
            d_pos - d_int as f64,
            s_left,
            spch,
        )
    };
    let _ = d_pos;
    let mut unit = 256i64;
    if ratio <= 1.0 / 16.0 {
        let div = ((2.0 / 16.0) / ratio) as i64;
        if div > 0 {
            unit /= div;
        }
        if unit <= 0 {
            unit = 1;
        }
    }
    let wk = AvgWork {
        unit,
        max,
        ratio,
        diff,
        stop,
        ofmul,
    };
    if tbl.is_empty() {
        return unit;
    }
    let mut pos = pos0;
    let mut idx = 0usize;
    if pos == end {
        set_avg_info_edge(&wk, &mut tbl[idx], pos);
    } else {
        set_avg_info_edge(&wk, &mut tbl[idx], pos);
        idx += 1;
        pos += 1;
        while pos < end && idx < tbl.len() {
            set_avg_info(&wk, &mut tbl[idx], pos);
            idx += 1;
            pos += 1;
        }
        if idx < tbl.len() {
            set_avg_info_edge(&wk, &mut tbl[idx], pos);
        }
    }
    unit
}

#[inline]
fn read_px(src: &[u8], off: i64) -> [i64; 4] {
    if off < 0 || (off as usize) + 4 > src.len() {
        return [0; 4];
    }
    let o = off as usize;
    [
        src[o] as i64,
        src[o + 1] as i64,
        src[o + 2] as i64,
        src[o + 3] as i64,
    ]
}

fn add_rect(sum: &mut [i64; 4], src: &[u8], mut p: i64, w: i64, h: i64, spch: i64, mul: i64) {
    if mul == 0 || w <= 0 || h <= 0 {
        return;
    }
    let mut rows = h;
    while rows > 0 {
        let mut q = p;
        let mut n = w;
        while n > 0 {
            let px = read_px(src, q);
            for k in 0..4 {
                sum[k] += px[k] * mul;
            }
            q += 4;
            n -= 1;
        }
        p += spch;
        rows -= 1;
    }
}

fn add_vert(
    sum: &mut [i64; 4],
    src: &[u8],
    mut p: i64,
    h: i64,
    spch: i64,
    mul1: i64,
    mul2: i64,
) {
    if mul1 == 0 || h <= 0 {
        return;
    }
    let mut n = h;
    while n > 0 {
        let px = read_px(src, p);
        sum[0] += px[0] * mul2;
        sum[1] += px[1] * mul2;
        sum[2] += px[2] * mul2;
        sum[3] += px[3] * mul1;
        p += spch;
        n -= 1;
    }
}

fn add_horz(
    sum: &mut [i64; 4],
    src: &[u8],
    mut p: i64,
    w: i64,
    mul1: i64,
    mul2: i64,
) {
    if mul1 == 0 || w <= 0 {
        return;
    }
    let mut n = w;
    while n > 0 {
        let px = read_px(src, p);
        sum[0] += px[0] * mul2;
        sum[1] += px[1] * mul2;
        sum[2] += px[2] * mul2;
        sum[3] += px[3] * mul1;
        p += 4;
        n -= 1;
    }
}

fn add_point(sum: &mut [i64; 4], src: &[u8], p: i64, mul1: i64, mul2: i64) {
    if mul1 == 0 {
        return;
    }
    let px = read_px(src, p);
    sum[0] += px[0] * mul2;
    sum[1] += px[1] * mul2;
    sum[2] += px[2] * mul2;
    sum[3] += px[3] * mul1;
}

fn layer_shrink_copy(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let mut dx = arg_real(args, 0);
    let mut dy = arg_real(args, 1);
    let mut dw = arg_real(args, 2);
    let mut dh = arg_real(args, 3);
    let Some((siw, sih, src)) = layer_snapshot(vm, &args[4]) else {
        return Err(TjsThrow::error("invalid parameter"));
    };
    let mut sx = arg_int(args, 5);
    let mut sy = arg_int(args, 6);
    let mut sw = arg_int(args, 7);
    let mut sh = arg_int(args, 8);

    if sw <= 0 || sh <= 0 || dw <= 0.0 || dh <= 0.0 || sw < dw as i64 || sh < dh as i64 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let (diw, dih) = {
        let st = vm.native_state::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("invalid parameter"));
        }
        (st.image_width, st.image_height)
    };

    let zx = dw / sw as f64;
    let zy = dh / sh as f64;
    if sx + sw <= 0 || sy + sh <= 0 || sx >= siw || sy >= sih {
        return Ok(Value::Void);
    }
    if sx < 0 {
        sw += sx;
        let dcut = zx * (-sx) as f64;
        dw -= dcut;
        sx = 0;
        dx += dcut;
    }
    if sy < 0 {
        sh += sy;
        let dcut = zy * (-sy) as f64;
        dh -= dcut;
        sy = 0;
        dy += dcut;
    }
    let scut = sx + sw - siw;
    if scut > 0 {
        sw -= scut;
        dw -= zx * scut as f64;
    }
    let scut = sy + sh - sih;
    if scut > 0 {
        sh -= scut;
        dh -= zy * scut as f64;
    }

    let dtx = rto_l(dx);
    let dty = rto_l(dy);
    let mut dtw = rto_l(dx + dw) - dtx;
    let mut dth = rto_l(dy + dh) - dty;
    if dx + dw > (dtx + dtw) as f64 {
        dtw += 1;
    }
    if dy + dh > (dty + dth) as f64 {
        dth += 1;
    }
    if dtx + dtw <= 0 || dty + dth <= 0 || dtx >= diw || dty >= dih {
        return Ok(Value::Void);
    }
    let dsx = if dtx < 0 { -dtx } else { 0 };
    let dsy = if dty < 0 { -dty } else { 0 };
    let dex = if dtx + dtw > diw { diw - dtx } else { dtw };
    let dey = if dty + dth > dih { dih - dty } else { dth };
    if dex <= dsx || dey <= dsy {
        return Ok(Value::Void);
    }

    let spch = siw * 4;
    let mut horz = vec![AvgInfo::default(); (dex - dsx) as usize];
    let mut vert = vec![AvgInfo::default(); (dey - dsy) as usize];
    let hu = make_avg_table(&mut horz, true, dsx, dex, sx, sw, dx, dw, dtx, spch);
    let vu = make_avg_table(&mut vert, false, dsy, dey, sy, sh, dy, dh, dty, spch);
    let unit = hu * vu;

    {
        let mut st = vm.native_state_mut::<LayerState>(this)?;
        let dpch = diw * 4;
        if st.pixels.len() < (diw * dih * 4) as usize {
            return Err(TjsThrow::error("invalid layer buffer"));
        }
        for y in dsy..dey {
            let vi = vert[(y - dsy) as usize];
            let dst_row = (dty + y) * dpch;
            for x in dsx..dex {
                let hi = horz[(x - dsx) as usize];
                let r = vi.offset + hi.offset;
                let w = hi.step;
                let h = vi.step;
                let ox = w * 4;
                let oy = h * spch;
                let mut sum = [0i64; 4];
                add_point(&mut sum, &src, r - 4 - spch, hi.ta * vi.ta, hi.tc * vi.tc);
                add_horz(&mut sum, &src, r - spch, w, hu * vi.ta, hu * vi.tc);
                add_point(&mut sum, &src, r + ox - spch, hi.ba * vi.ta, hi.bc * vi.tc);
                add_vert(&mut sum, &src, r - 4, h, spch, hi.ta * vu, hi.tc * vu);
                add_rect(&mut sum, &src, r, w, h, spch, unit);
                add_vert(&mut sum, &src, r + ox, h, spch, hi.ba * vu, hi.bc * vu);
                add_point(&mut sum, &src, r - 4 + oy, hi.ta * vi.ba, hi.tc * vi.bc);
                add_horz(&mut sum, &src, r + oy, w, hu * vi.ba, hu * vi.bc);
                add_point(&mut sum, &src, r + ox + oy, hi.ba * vi.ba, hi.bc * vi.bc);
                let div = hi.total * vi.total;
                if div == 0 {
                    continue;
                }
                let di = (dst_row + (dtx + x) * 4) as usize;
                if di + 4 <= st.pixels.len() {
                    st.pixels[di] = (sum[0] / div) as u8;
                    st.pixels[di + 1] = (sum[1] / div) as u8;
                    st.pixels[di + 2] = (sum[2] / div) as u8;
                    st.pixels[di + 3] = (sum[3] / div) as u8;
                }
            }
        }
        st.touch_image();
    }
    mark_dirty(vm);
    Ok(Value::Void)
}

fn shrink_line(
    dst: &mut [u8],
    dst_off: &mut usize,
    src: &[u8],
    src_off: &mut i64,
    len: i64,
    shrink: i64,
    step: i64,
    tstep: i64,
) {
    if len <= 0 || shrink <= 0 {
        return;
    }
    if shrink == 1 {
        let mut n = len;
        while n > 0 {
            let px = read_px(src, *src_off);
            if *dst_off + 4 <= dst.len() {
                dst[*dst_off] = px[0] as u8;
                dst[*dst_off + 1] = px[1] as u8;
                dst[*dst_off + 2] = px[2] as u8;
                dst[*dst_off + 3] = 255;
            }
            *dst_off += 4;
            *src_off += step;
            n -= 1;
        }
    } else {
        let mut n = len;
        while n > 0 {
            let mut sr = 0i64;
            let mut sg = 0i64;
            let mut sb = 0i64;
            let mut tr = *src_off;
            let mut sub = shrink;
            while sub > 0 {
                let px = read_px(src, tr);
                sr += px[0];
                sg += px[1];
                sb += px[2];
                tr += tstep;
                sub -= 1;
            }
            if *dst_off + 4 <= dst.len() {
                dst[*dst_off] = (sr / shrink) as u8;
                dst[*dst_off + 1] = (sg / shrink) as u8;
                dst[*dst_off + 2] = (sb / shrink) as u8;
                dst[*dst_off + 3] = 255;
            }
            *dst_off += 4;
            *src_off += step;
            n -= 1;
        }
    }
}

fn shrink_line_x(dst: &mut [u8], dst_off: &mut usize, src: &[u8], row_off: i64, siw: i64, stepx: i64) {
    let xdiv = siw / stepx;
    let xrem = siw - xdiv * stepx;
    let mut r = row_off;
    shrink_line(dst, dst_off, src, &mut r, xdiv, stepx, stepx * 4, 4);
    if xrem > 0 {
        shrink_line(dst, dst_off, src, &mut r, 1, xrem, 0, 4);
    }
}

fn shrink_line_y(dst: &mut [u8], dst_off: usize, buf: &[u8], diw: i64, bpch: i64, shrink: i64) {
    let mut w = dst_off;
    let mut r = 0i64;
    shrink_line(dst, &mut w, buf, &mut r, diw, shrink, 4, bpch);
}

fn layer_shrink_copy_fast(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let stepx = arg_int(args, 1);
    let mut stepy = if args.len() >= 3 { arg_int(args, 2) } else { 0 };
    if stepy == 0 {
        stepy = stepx;
    }
    let Some((siw, sih, src)) = layer_snapshot(vm, &args[0]) else {
        return Err(TjsThrow::error("invalid parameter"));
    };
    if stepx <= 0 || stepy <= 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let nw = (siw + stepx - 1) / stepx;
    let nh = (sih + stepy - 1) / stepy;
    if nw <= 0 || nh <= 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    vm.invoke_member(
        this,
        "setImageSize",
        vec![Value::Integer(nw), Value::Integer(nh)],
    )?;
    let diw = nw;
    let dih = nh;
    let spch = siw * 4;
    let dpch = diw * 4;
    {
        let mut st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width != diw || st.image_height != dih {
            st.resize_image(diw, dih);
        }
        if st.pixels.len() < (diw * dih * 4) as usize {
            return Err(TjsThrow::error("invalid parameter"));
        }
        let xdiv = siw / stepx;
        let xrem = siw - xdiv * stepx;
        let mut pd_row = 0i64;
        let mut ps_row = 0i64;
        if stepy <= 1 {
            for _y in 0..sih {
                let mut d = pd_row as usize;
                let mut r = ps_row;
                shrink_line(&mut st.pixels, &mut d, &src, &mut r, xdiv, stepx, stepx * 4, 4);
                if xrem > 0 {
                    shrink_line(&mut st.pixels, &mut d, &src, &mut r, 1, xrem, 0, 4);
                }
                pd_row += dpch;
                ps_row += spch;
            }
        } else {
            let bpch = diw * 4;
            let mut buf = vec![0u8; (bpch * stepy) as usize];
            let mut div = sih / stepy;
            let mut out_row = 0i64;
            while div > 0 {
                let mut ofs = 0usize;
                for _sub in 0..stepy {
                    let mut d = ofs;
                    shrink_line_x(&mut buf, &mut d, &src, ps_row, siw, stepx);
                    ofs += bpch as usize;
                    ps_row += spch;
                }
                shrink_line_y(&mut st.pixels, out_row as usize, &buf, diw, bpch, stepy);
                out_row += dpch;
                div -= 1;
            }
            let used = (sih / stepy) * stepy;
            let yrem = sih - used;
            if yrem > 0 {
                let mut ofs = 0usize;
                for _sub in 0..yrem {
                    let mut d = ofs;
                    shrink_line_x(&mut buf, &mut d, &src, ps_row, siw, stepx);
                    ofs += bpch as usize;
                    ps_row += spch;
                }
                shrink_line_y(&mut st.pixels, out_row as usize, &buf, diw, bpch, yrem);
            }
        }
        st.touch_image();
    }
    mark_dirty(vm);
    Ok(Value::Void)
}

const fn lmethod(name: &'static str, func: tjs2::NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(func),
    }
}

static LAYER_MEMBERS: &[NativeMemberDef] = &[
    lmethod("shrinkCopy", layer_shrink_copy),
    lmethod("shrinkCopyFast", layer_shrink_copy_fast),
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", LAYER_MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "shrinkCopy.dll",
    register,
    unregister: None,
};
