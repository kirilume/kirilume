//! `layerExAreaAverage.dll` plugin: `Layer.stretchCopyAA` area-average
//! downscale (12-bit fixed-point weights), ported from
//! `plugins/LayerExAreaAverage.cpp`.

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

const DOT_BASE: i64 = 12;

#[inline]
fn int2fix(a: i64) -> i64 {
    a << DOT_BASE
}

#[inline]
fn real2fix(a: f64) -> i64 {
    (a * (1i64 << DOT_BASE) as f64) as i64
}

#[inline]
fn fix2int(a: i64) -> i64 {
    a >> DOT_BASE
}

#[inline]
fn mul_fix(a: i64, b: i64) -> i64 {
    (a * b) >> DOT_BASE
}

fn arg_int(args: &[Value], idx: usize) -> i64 {
    tjs2::ops::to_integer(args.get(idx).unwrap_or(&Value::Void))
}

fn stretch_copy_aa(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let mut d_left = arg_int(args, 0);
    let mut d_top = arg_int(args, 1);
    let mut d_width = arg_int(args, 2);
    let mut d_height = arg_int(args, 3);
    let src_id = args[4]
        .as_object()
        .ok_or_else(|| TjsThrow::error("source must be Layer."))?;
    let mut s_left = arg_int(args, 5);
    let mut s_top = arg_int(args, 6);
    let mut s_width = arg_int(args, 7);
    let mut s_height = arg_int(args, 8);

    let (d_iw, d_ih) = {
        let st = vm.native_state::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("dest must be Layer."));
        }
        (st.image_width, st.image_height)
    };
    let (s_iw, s_ih, src_px) = {
        let st = vm.native_state::<LayerState>(src_id)?;
        let w = st.image_width;
        let h = st.image_height;
        if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
            return Err(TjsThrow::error("source must be Layer."));
        }
        (w, h, st.pixels.clone())
    };

    if d_width > s_width || d_height > s_height {
        return Err(TjsThrow::error(
            "stretchCopyAA は拡大処理を行なえません。",
        ));
    }
    if d_width <= 0 || d_height <= 0 || s_width <= 0 || s_height <= 0 {
        return Ok(Value::Void);
    }

    if d_left + d_width > d_iw {
        let dw = d_iw - d_left;
        s_width = (s_width as f64 * (dw as f64 / d_width as f64)) as i64;
        d_width = dw;
    }
    if s_left + s_width > s_iw {
        let sw = s_iw - s_left;
        d_width = (d_width as f64 * (sw as f64 / s_width as f64)) as i64;
        s_width = sw;
    }
    if d_top + d_height > d_ih {
        let dh = d_ih - d_top;
        s_height = (s_height as f64 * (dh as f64 / d_height as f64)) as i64;
        d_height = dh;
    }
    if s_top + s_height > s_ih {
        let sh = s_ih - s_top;
        d_height = (d_height as f64 * (sh as f64 / s_height as f64)) as i64;
        s_height = sh;
    }
    if d_width <= 0 || d_height <= 0 || s_width <= 0 || s_height <= 0 {
        return Ok(Value::Void);
    }

    let sl = int2fix(s_left);
    let stv = int2fix(s_top);
    let rw = real2fix(s_width as f64 / d_width as f64);
    let rh = real2fix(s_height as f64 / d_height as f64);
    if rw <= 0 || rh <= 0 {
        return Ok(Value::Void);
    }

    {
        let mut dst = vm.native_state_mut::<LayerState>(this)?;
        if dst.pixels.len() < (d_iw * d_ih * 4) as usize {
            return Err(TjsThrow::error("dest must be Layer."));
        }
        for y in 0..d_height {
            let out_y = y + d_top;
            if out_y < 0 || out_y >= d_ih {
                continue;
            }
            for x in 0..d_width {
                let out_x = x + d_left;
                if out_x < 0 || out_x >= d_iw {
                    continue;
                }
                let x1 = sl + x * rw;
                let y1 = stv + y * rh;
                let x2 = x1 + rw;
                let y2 = y1 + rh;
                let sx = fix2int(x1);
                let sy = fix2int(y1);
                let mut ex = fix2int(x2 + int2fix(1) - 1);
                let mut ey = fix2int(y2 + int2fix(1) - 1);
                if ex >= s_iw {
                    ex = s_iw - 1;
                }
                if ey >= s_ih {
                    ey = s_ih - 1;
                }
                let mut total_a = 0i64;
                let mut a_acc = 0i64;
                let mut total_rgb = 0i64;
                let mut r_acc = 0i64;
                let mut g_acc = 0i64;
                let mut b_acc = 0i64;
                let mut total_trgb = 0i64;
                let mut tr = 0i64;
                let mut tg = 0i64;
                let mut tb = 0i64;
                let mut ay = sy;
                while ay < ey {
                    let mut e1 = int2fix(ay);
                    let mut e2 = int2fix(ay + 1);
                    if e1 < y1 {
                        e1 = y1;
                    }
                    if e2 > y2 {
                        e2 = y2;
                    }
                    let ah = e2 - e1;
                    let mut ax = sx;
                    while ax < ex {
                        let mut e1x = int2fix(ax);
                        let mut e2x = int2fix(ax + 1);
                        if e1x < x1 {
                            e1x = x1;
                        }
                        if e2x > x2 {
                            e2x = x2;
                        }
                        let aw = e2x - e1x;
                        let mut area = mul_fix(aw, ah);
                        total_a += area;
                        let idx = ((ay * s_iw + ax) * 4) as usize;
                        let alpha = src_px[idx + 3] as i64;
                        a_acc += alpha * area;
                        if alpha > 0 {
                            area = (area * alpha) >> 8;
                            r_acc += src_px[idx] as i64 * area;
                            g_acc += src_px[idx + 1] as i64 * area;
                            b_acc += src_px[idx + 2] as i64 * area;
                            total_rgb += area;
                        } else {
                            tr += src_px[idx] as i64 * area;
                            tg += src_px[idx + 1] as i64 * area;
                            tb += src_px[idx + 2] as i64 * area;
                            total_trgb += area;
                        }
                        ax += 1;
                    }
                    ay += 1;
                }
                if total_a == 0 {
                    continue;
                }
                let a_out = a_acc / total_a;
                let (mut r_out, mut g_out, mut b_out);
                if total_rgb == 0 {
                    total_rgb = total_trgb;
                    r_out = tr;
                    g_out = tg;
                    b_out = tb;
                } else {
                    r_out = r_acc;
                    g_out = g_acc;
                    b_out = b_acc;
                }
                if total_rgb == 0 {
                    r_out = 0;
                    g_out = 0;
                    b_out = 0;
                } else {
                    r_out /= total_rgb;
                    g_out /= total_rgb;
                    b_out /= total_rgb;
                }
                let di = ((out_y * d_iw + out_x) * 4) as usize;
                dst.pixels[di] = (r_out & 0xff) as u8;
                dst.pixels[di + 1] = (g_out & 0xff) as u8;
                dst.pixels[di + 2] = (b_out & 0xff) as u8;
                dst.pixels[di + 3] = (a_out & 0xff) as u8;
            }
        }
        dst.touch_image();
    }
    let _ = vm.call_method(
        Value::Object(this),
        "update",
        vec![
            Value::Integer(d_left),
            Value::Integer(d_top),
            Value::Integer(d_width),
            Value::Integer(d_height),
        ],
    );
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

static LAYER_MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "stretchCopyAA",
    flags: MemberFlags::NONE,
    kind: NativeMemberKind::Method(stretch_copy_aa),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", LAYER_MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerExAreaAverage.dll",
    register,
    unregister: None,
};
