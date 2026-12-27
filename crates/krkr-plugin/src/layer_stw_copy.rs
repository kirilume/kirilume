//! Rust port of the game-shipped `layerStwCopy.dll` plugin. Attaches
//! `Layer.stitchWrappedCopy(dx, dy, dw, dh, src, sx, sy, sw, sh, arr)`:
//! copies a source layer rectangle into the destination layer, tiling
//! vertically by `arr[(yOffset + row) % arr.count]` and wrapping both axes
//! within the source rectangle.

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn arg_int(args: &[Value], idx: usize) -> i64 {
    args.get(idx).map(tjs2::ops::to_integer).unwrap_or(0)
}

fn arg_int_default(args: &[Value], idx: usize, dflt: i64) -> i64 {
    match args.get(idx) {
        None | Some(Value::Void) => dflt,
        Some(v) => tjs2::ops::to_integer(v),
    }
}

fn intersect(a: (i64, i64, i64, i64), b: (i64, i64, i64, i64)) -> Option<(i64, i64, i64, i64)> {
    let l = a.0.max(b.0);
    let t = a.1.max(b.1);
    let r = a.2.min(b.2);
    let btm = a.3.min(b.3);
    if r > l && btm > t {
        Some((l, t, r, btm))
    } else {
        None
    }
}

fn mod_nonneg(a: i64, m: i64) -> i64 {
    if m <= 0 {
        return 0;
    }
    let r = a % m;
    if r < 0 {
        r + m
    } else {
        r
    }
}

fn mark_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn layer_stitch_wrapped_copy(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let src_id = match args.get(4) {
        Some(Value::Object(id)) => *id,
        _ => return Err(TjsThrow::error("invalid parameter")),
    };
    let a = arg_int(args, 0);
    let b = arg_int(args, 1);
    let c = arg_int_default(args, 2, -1);
    let d = arg_int_default(args, 3, -1);
    let f = arg_int(args, 5);
    let g = arg_int(args, 6);
    let h = arg_int_default(args, 7, -1);
    let i = arg_int_default(args, 8, -1);

    let (src_iw, src_ih) = {
        let s = vm.native_state::<LayerState>(src_id)?;
        if s.image_width <= 0 || s.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        (s.image_width, s.image_height)
    };
    let (dst_iw, dst_ih, dst_clip) = {
        let s = vm.native_state::<LayerState>(this)?;
        if s.image_width <= 0 || s.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        (s.image_width, s.image_height, s.clip_bounds())
    };

    let sw = if h < 0 { src_iw } else { h };
    let sh = if i < 0 { src_ih } else { i };
    let Some(src_rect) = intersect((f, g, f + sw, g + sh), (0, 0, src_iw, src_ih)) else {
        return Ok(Value::Void);
    };
    let dw = if c < 0 { dst_iw } else { c };
    let dh = if d < 0 { dst_ih } else { d };
    let Some(dst_rect) = intersect((a, b, a + dw, b + dh), dst_clip) else {
        return Ok(Value::Void);
    };
    let x_off = a - dst_rect.0;
    let y_off = b - dst_rect.1;

    let wrap_val = args.get(9).cloned().unwrap_or(Value::Void);
    let wrap_id = match wrap_val {
        Value::Object(id) => Some(id),
        _ => None,
    };
    let count = if wrap_id.is_none() {
        0
    } else {
        tjs2::ops::to_integer(
            &vm.get_prop_value(&wrap_val, "count")
                .unwrap_or(Value::Void),
        )
        .max(0)
    };
    let arr_values: Vec<i64> = if count > 0 && count <= 65536 {
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let v = vm
                .get_index(&wrap_val, &Value::Integer(idx))
                .unwrap_or(Value::Void);
            out.push(tjs2::ops::to_integer(&v));
        }
        out
    } else {
        Vec::new()
    };

    let dest_w = (dst_rect.2 - dst_rect.0) as usize;
    let dest_h = (dst_rect.3 - dst_rect.1) as usize;
    let mut row_x = Vec::with_capacity(dest_h);
    for row in 0..dest_h {
        let y_rel = y_off + row as i64;
        let arr_val = if count > 0 {
            let idx = mod_nonneg(y_rel, count);
            if !arr_values.is_empty() {
                arr_values[idx as usize]
            } else {
                let v = vm
                    .get_index(&wrap_val, &Value::Integer(idx))
                    .unwrap_or(Value::Void);
                tjs2::ops::to_integer(&v)
            }
        } else {
            0
        };
        row_x.push(x_off + arr_val);
    }

    let src_rect_w = (src_rect.2 - src_rect.0) as usize;
    let src_rect_h = (src_rect.3 - src_rect.1) as usize;
    let src_rows: Vec<u8> = {
        let s = vm.native_state::<LayerState>(src_id)?;
        let pitch = s.image_width.max(0) as usize * 4;
        let mut buf = vec![0u8; src_rect_w * src_rect_h * 4];
        for yy in 0..src_rect_h {
            let sy = src_rect.1 as usize + yy;
            let s0 = sy * pitch + src_rect.0 as usize * 4;
            let len = src_rect_w * 4;
            let d0 = yy * len;
            if s0 + len <= s.pixels.len() {
                buf[d0..d0 + len].copy_from_slice(&s.pixels[s0..s0 + len]);
            }
        }
        buf
    };

    let mut st = vm.native_state_mut::<LayerState>(this)?;
    let pitch = st.image_width.max(0) as usize * 4;
    if st.pixels.len() < pitch * st.image_height.max(0) as usize {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    for row in 0..dest_h {
        let src_y = mod_nonneg(y_off + row as i64, src_rect_h as i64) as usize;
        let mut sx = mod_nonneg(row_x[row], src_rect_w as i64) as usize;
        let dy = dst_rect.1 as usize + row;
        let mut d0 = dy * pitch + dst_rect.0 as usize * 4;
        let src_row0 = src_y * src_rect_w * 4;
        let mut remaining = dest_w;
        while remaining > 0 {
            let chunk = (src_rect_w - sx).min(remaining);
            let s0 = src_row0 + sx * 4;
            let n = chunk * 4;
            if d0 + n > st.pixels.len() || s0 + n > src_rows.len() {
                break;
            }
            st.pixels[d0..d0 + n].copy_from_slice(&src_rows[s0..s0 + n]);
            d0 += n;
            remaining -= chunk;
            sx += chunk;
            if sx >= src_rect_w {
                sx = 0;
            }
        }
    }
    st.touch_image();
    drop(st);
    mark_render(vm);
    Ok(Value::Void)
}

pub static MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "stitchWrappedCopy",
    flags: MemberFlags::NONE,
    kind: NativeMemberKind::Method(layer_stitch_wrapped_copy),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerStwCopy.dll",
    register,
    unregister: None,
};
