//! Rust port of the original internal `layerExBTOA.dll` plugin
//! (`plugins/LayerExBTOA.cpp`). Attaches the alpha/province buffer helpers to
//! the core `Layer` class, matching `NCB_ATTACH_FUNCTION(..., Layer, ...)`.

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, NativeMethodFn, ObjId, TjsThrow, Value, Vm};

fn arg_int(args: &[Value], idx: usize) -> i64 {
    match args.get(idx) {
        Some(Value::Integer(i)) => *i,
        Some(Value::Real(r)) => *r as i64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn layer_size(vm: &Vm, id: ObjId) -> Option<(i64, i64)> {
    let st = vm.native_state::<LayerState>(id).ok()?;
    let w = st.image_width;
    let h = st.image_height;
    if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
        return None;
    }
    Some((w, h))
}

fn mark_dirty(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn copy_right_blue_to_left_alpha(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    let w = st.image_width;
    let h = st.image_height;
    if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
        return Err(TjsThrow::error("dest must be Layer."));
    }
    let half = w / 2;
    let pitch = w * 4;
    for y in 0..h {
        let row = y * pitch;
        for x in 0..half {
            let s = (row + (half + x) * 4) as usize;
            let d = (row + x * 4) as usize;
            st.pixels[d + 3] = st.pixels[s + 2];
        }
    }
    st.touch_image();
    drop(st);
    mark_dirty(vm);
    Ok(Value::Void)
}

fn copy_bottom_blue_to_top_alpha(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    let w = st.image_width;
    let h = st.image_height;
    if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
        return Err(TjsThrow::error("dest must be Layer."));
    }
    let half = h / 2;
    let pitch = w * 4;
    for y in 0..half {
        let srow = (half + y) * pitch;
        let drow = y * pitch;
        for x in 0..w {
            let s = (srow + x * 4) as usize;
            let d = (drow + x * 4) as usize;
            st.pixels[d + 3] = st.pixels[s + 2];
        }
    }
    st.touch_image();
    drop(st);
    mark_dirty(vm);
    Ok(Value::Void)
}

fn fill_alpha(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    let w = st.image_width;
    let h = st.image_height;
    if w <= 0 || h <= 0 || st.pixels.len() < (w * h * 4) as usize {
        return Err(TjsThrow::error("dest must be Layer."));
    }
    let n = (w * h) as usize;
    for i in 0..n {
        st.pixels[i * 4 + 3] = 0xff;
    }
    st.touch_image();
    drop(st);
    mark_dirty(vm);
    Ok(Value::Void)
}

fn copy_alpha_to_province(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let threshold = if !args.is_empty() && !args[0].is_void() {
        arg_int(args, 0)
    } else {
        -1
    };
    let Some((w, h)) = layer_size(vm, this) else {
        return Err(TjsThrow::error("src must be Layer."));
    };
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.province.is_empty() || st.province_w <= 0 || st.province_h <= 0 {
        return Err(TjsThrow::error("dst has no province image."));
    }
    let pw = st.province_w;
    let ph = st.province_h;
    if pw < w || ph < h || st.province.len() < (pw * ph) as usize {
        return Err(TjsThrow::error("dst has no province image."));
    }
    let (mode, th) = if threshold < 0 {
        (0, 0u8)
    } else if threshold < 256 {
        (1, (threshold & 255) as u8)
    } else {
        (2, 0u8)
    };
    let src_pitch = w * 4;
    let dst_pitch = pw;
    for y in 0..h {
        let srow = (y * src_pitch) as usize;
        let drow = (y * dst_pitch) as usize;
        for x in 0..w {
            let a = st.pixels[srow + (x * 4) as usize + 3];
            let v = match mode {
                0 => a,
                1 => (a >= th) as u8,
                _ => 0,
            };
            st.province[drow + x as usize] = v;
        }
    }
    st.touch_image();
    drop(st);
    mark_dirty(vm);
    Ok(Value::Void)
}

fn clip_alpha_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 7 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let mut dx = arg_int(args, 0);
    let mut dy = arg_int(args, 1);
    let src_id = args[2]
        .as_object()
        .ok_or_else(|| TjsThrow::error("src must be Layer."))?;
    let mut sx = arg_int(args, 3);
    let mut sy = arg_int(args, 4);
    let mut w = arg_int(args, 5);
    let mut h = arg_int(args, 6);
    let mut clr = false;
    let mut clrval = 0u8;
    if args.len() >= 8 && !args[7].is_void() {
        let n = arg_int(args, 7);
        if (0..256).contains(&n) {
            clr = true;
            clrval = (n & 255) as u8;
        }
    }
    if w <= 0 || h <= 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let Some((diw, dih)) = layer_size(vm, this) else {
        return Err(TjsThrow::error("dest must be Layer."));
    };
    let Some((siw, sih)) = layer_size(vm, src_id) else {
        return Err(TjsThrow::error("src must be Layer."));
    };
    let src_pixels = match vm.native_state::<LayerState>(src_id) {
        Ok(st) => st.pixels.clone(),
        Err(_) => return Err(TjsThrow::error("src must be Layer.")),
    };
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.pixels.len() < (diw * dih * 4) as usize {
        return Err(TjsThrow::error("Layer has no images."));
    }
    let dpitch = diw * 4;
    let spitch = siw * 4;
    let mut modified = false;
    let mut clipped = true;

    if sx + w <= 0 || sy + h <= 0 || sx >= siw || sy >= sih {
        clipped = false;
    } else {
        if sx < 0 {
            w += sx;
            dx -= sx;
            sx = 0;
        }
        if sy < 0 {
            h += sy;
            dy -= sy;
            sy = 0;
        }
        let cut = sx + w - siw;
        if cut > 0 {
            w -= cut;
        }
        let cut = sy + h - sih;
        if cut > 0 {
            h -= cut;
        }
        if dx + w <= 0 || dy + h <= 0 || dx >= diw || dy >= dih {
            clipped = false;
        } else {
            if dx < 0 {
                w += dx;
                sx -= dx;
                dx = 0;
            }
            if dy < 0 {
                h += dy;
                sy -= dy;
                dy = 0;
            }
            let cut = dx + w - diw;
            if cut > 0 {
                w -= cut;
            }
            let cut = dy + h - dih;
            if cut > 0 {
                h -= cut;
            }
            if w <= 0 || h <= 0 {
                clipped = false;
            }
        }
    }

    if !clipped {
        if clr {
            let n = (diw * dih) as usize;
            for i in 0..n {
                st.pixels[i * 4 + 3] = clrval;
            }
            modified = true;
        }
    } else {
        if clr {
            for y in 0..dy {
                let row = (y * dpitch) as usize;
                for x in 0..diw {
                    st.pixels[row + (x * 4) as usize + 3] = clrval;
                }
            }
            for y in (dy + h)..dih {
                let row = (y * dpitch) as usize;
                for x in 0..diw {
                    st.pixels[row + (x * 4) as usize + 3] = clrval;
                }
            }
        }
        for y in 0..h {
            let drow = ((y + dy) * dpitch) as usize;
            let srow = ((y + sy) * spitch) as usize;
            if clr {
                for x in 0..dx {
                    st.pixels[drow + (x * 4) as usize + 3] = clrval;
                }
            }
            for x in 0..w {
                let di = drow + ((dx + x) * 4) as usize + 3;
                let si = srow + ((sx + x) * 4) as usize + 3;
                let a = st.pixels[di] as u32;
                let b = src_pixels[si] as u32;
                let n = a * b;
                st.pixels[di] = ((n + (n >> 7)) >> 8) as u8;
            }
            if clr {
                for x in (dx + w)..diw {
                    st.pixels[drow + (x * 4) as usize + 3] = clrval;
                }
            }
        }
        modified = true;
    }
    if modified {
        st.touch_image();
        drop(st);
        mark_dirty(vm);
    }
    Ok(Value::Void)
}

fn fill_by_province(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let index = (arg_int(args, 0) & 0xff) as u8;
    let color = arg_int(args, 1) as u32;
    let r = ((color >> 16) & 0xff) as u8;
    let g = ((color >> 8) & 0xff) as u8;
    let b = (color & 0xff) as u8;
    let a = ((color >> 24) & 0xff) as u8;
    let Some((w, h)) = layer_size(vm, this) else {
        return Err(TjsThrow::error("must be Layer."));
    };
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.province.is_empty() || st.province_w <= 0 || st.province_h <= 0 {
        return Err(TjsThrow::error("no province image."));
    }
    let pw = st.province_w;
    let ph = st.province_h;
    if st.province.len() < (pw * ph) as usize {
        return Err(TjsThrow::error("no province image."));
    }
    let dpitch = w * 4;
    for y in 0..h.min(ph) {
        let prow = (y * pw) as usize;
        let drow = (y * dpitch) as usize;
        for x in 0..w.min(pw) {
            if st.province[prow + x as usize] == index {
                let d = drow + (x * 4) as usize;
                st.pixels[d] = r;
                st.pixels[d + 1] = g;
                st.pixels[d + 2] = b;
                st.pixels[d + 3] = a;
            }
        }
    }
    st.touch_image();
    drop(st);
    mark_dirty(vm);
    Ok(Value::Void)
}

const fn m_method(name: &'static str, func: NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(func),
    }
}

pub static LAYER_MEMBERS: &[NativeMemberDef] = &[
    m_method("copyRightBlueToLeftAlpha", copy_right_blue_to_left_alpha),
    m_method("copyBottomBlueToTopAlpha", copy_bottom_blue_to_top_alpha),
    m_method("fillAlpha", fill_alpha),
    m_method("copyAlphaToProvince", copy_alpha_to_province),
    m_method("clipAlphaRect", clip_alpha_rect),
    m_method("fillByProvince", fill_by_province),
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", LAYER_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerExBTOA.dll",
    register,
    unregister: None,
};
