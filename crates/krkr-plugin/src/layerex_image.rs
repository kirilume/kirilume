//! Rust port of the original internal `layerExImage.dll` plugin
//! (`plugins/LayerExImage.cpp`). Attaches the image-effect methods (`light`,
//! `colorize`, `modulate`, `noise`, `generateWhiteNoise`) to the core `Layer`
//! class, matching `NCB_ATTACH_CLASS_WITH_HOOK(layerExImage, Layer)`.

use std::sync::atomic::{AtomicU32, Ordering};

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm,
};

fn next_rand() -> u32 {
    static STATE: AtomicU32 = AtomicU32::new(0x1234_5678);
    let mut cur = STATE.load(Ordering::Relaxed);
    loop {
        let next = cur.wrapping_mul(1664525).wrapping_add(1013904223);
        match STATE.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => cur = actual,
        }
    }
}

fn rand_unit() -> f32 {
    next_rand() as f32 / u32::MAX as f32
}

fn mark_modified(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn hsv_hue_to_rgb(n1: f32, n2: f32, mut hue: f32) -> u8 {
    if hue > 360.0 {
        hue -= 360.0;
    } else if hue < 0.0 {
        hue += 360.0;
    }
    let value = if hue < 60.0 {
        n1 + (n2 - n1) * hue / 60.0
    } else if hue < 180.0 {
        n2
    } else if hue < 240.0 {
        n1 + (n2 - n1) * (240.0 - hue) / 60.0
    } else {
        n1
    };
    (value * 255.0) as u8
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let r = r as i32;
    let g = g as i32;
    let b = b as i32;
    let cmax = r.max(g).max(b);
    let cmin = r.min(g).min(b);
    let l = (((cmax + cmin) * 255) + 255) / (2 * 255);
    let (h, s);
    if cmax == cmin {
        s = 0;
        h = 170;
    } else {
        if l <= 127 {
            s = (((cmax - cmin) * 255) + ((cmax + cmin) / 2)) / (cmax + cmin);
        } else {
            s = (((cmax - cmin) * 255) + ((2 * 255 - cmax - cmin) / 2))
                / (2 * 255 - cmax - cmin);
        }
        let rdelta = (((cmax - r) * 42) + ((cmax - cmin) / 2)) / (cmax - cmin);
        let gdelta = (((cmax - g) * 42) + ((cmax - cmin) / 2)) / (cmax - cmin);
        let bdelta = (((cmax - b) * 42) + ((cmax - cmin) / 2)) / (cmax - cmin);
        let raw = if r == cmax {
            bdelta - gdelta
        } else if g == cmax {
            85 + rdelta - bdelta
        } else {
            170 + gdelta - rdelta
        };
        let raw = if raw > 255 { raw - 255 } else { raw };
        h = raw;
    }
    ((h & 0xff) as u8, (s & 0xff) as u8, (l & 0xff) as u8)
}

fn hsl_to_rgb(h: u8, s: u8, l: u8) -> (u8, u8, u8) {
    let hf = h as f32 * 360.0 / 255.0;
    let sf = s as f32 / 255.0;
    let lf = l as f32 / 255.0;
    if s == 0 {
        let v = (lf * 255.0) as u8;
        return (v, v, v);
    }
    let m2 = if lf <= 0.5 {
        lf * (1.0 + sf)
    } else {
        lf + sf - lf * sf
    };
    let m1 = 2.0 * lf - m2;
    (
        hsv_hue_to_rgb(m1, m2, hf + 120.0),
        hsv_hue_to_rgb(m1, m2, hf),
        hsv_hue_to_rgb(m1, m2, hf - 120.0),
    )
}

fn layer_light(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut brightness = args.first().map(tjs2::ops::to_integer).unwrap_or(0) as i32;
    let contrast = args.get(1).map(tjs2::ops::to_integer).unwrap_or(0) as i32;
    let c = (100 + contrast) as f32 / 100.0;
    brightness += 128;
    let mut table = [0u8; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let v = ((i as f32 - 128.0) * c + brightness as f32) as i32;
        *slot = v.clamp(0, 255) as u8;
    }
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    let x0 = cx0.clamp(0, iw as i64) as usize;
    let y0 = cy0.clamp(0, ih as i64) as usize;
    let x1 = cx1.clamp(0, iw as i64) as usize;
    let y1 = cy1.clamp(0, ih as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * iw + x) * 4;
            if i + 4 <= st.pixels.len() {
                st.pixels[i] = table[st.pixels[i] as usize];
                st.pixels[i + 1] = table[st.pixels[i + 1] as usize];
                st.pixels[i + 2] = table[st.pixels[i + 2] as usize];
            }
        }
    }
    st.touch_image();
    drop(st);
    mark_modified(vm);
    Ok(Value::Void)
}

fn layer_colorize(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let hue = args.first().map(tjs2::ops::to_integer).unwrap_or(0) as u8;
    let sat = args.get(1).map(tjs2::ops::to_integer).unwrap_or(0) as u8;
    let mut blend = args.get(2).map(tjs2::ops::to_real).unwrap_or(0.0);
    if blend < 0.0 {
        blend = 0.0;
    }
    if blend > 1.0 {
        blend = 1.0;
    }
    let a0 = (256.0 * blend) as i32;
    let a1 = 256 - a0;
    let full = blend > 0.999;
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    let x0 = cx0.clamp(0, iw as i64) as usize;
    let y0 = cy0.clamp(0, ih as i64) as usize;
    let x1 = cx1.clamp(0, iw as i64) as usize;
    let y1 = cy1.clamp(0, ih as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * iw + x) * 4;
            if i + 4 > st.pixels.len() {
                continue;
            }
            let r = st.pixels[i];
            let g = st.pixels[i + 1];
            let b = st.pixels[i + 2];
            let (_, _, l) = rgb_to_hsl(r, g, b);
            let (nr, ng, nb) = hsl_to_rgb(hue, sat, l);
            if full {
                st.pixels[i] = nr;
                st.pixels[i + 1] = ng;
                st.pixels[i + 2] = nb;
            } else {
                st.pixels[i] = ((nr as i32 * a0 + r as i32 * a1) >> 8) as u8;
                st.pixels[i + 1] = ((ng as i32 * a0 + g as i32 * a1) >> 8) as u8;
                st.pixels[i + 2] = ((nb as i32 * a0 + b as i32 * a1) >> 8) as u8;
            }
        }
    }
    st.touch_image();
    drop(st);
    mark_modified(vm);
    Ok(Value::Void)
}

fn hue2rgb(n1: f64, n2: f64, mut hue: f64) -> i32 {
    if hue < 0.0 {
        hue += 1.0;
    } else if hue > 1.0 {
        hue -= 1.0;
    }
    let color = if hue < 1.0 / 6.0 {
        n1 + (n2 - n1) * hue * 6.0
    } else if hue < 1.0 / 2.0 {
        n2
    } else if hue < 2.0 / 3.0 {
        n1 + (n2 - n1) * (2.0 / 3.0 - hue) * 6.0
    } else {
        n1
    };
    (color * 255.0) as i32
}

fn modulate_pixel(r: &mut i32, g: &mut i32, b: &mut i32, h: f64, s: f64, l: f64) {
    let red = *r as f64 / 255.0;
    let green = *g as f64 / 255.0;
    let blue = *b as f64 / 255.0;
    let cmax = red.max(green).max(blue);
    let cmin = red.min(green).min(blue);
    let delta = cmax - cmin;
    let add = cmax + cmin;
    let mut luminance = add / 2.0;
    let mut saturation;
    let mut hue;
    if delta == 0.0 {
        saturation = 0.0;
        hue = 0.0;
    } else {
        saturation = if luminance < 0.5 {
            delta / add
        } else {
            delta / (2.0 - add)
        };
        hue = if red == cmax {
            (green - blue) / delta
        } else if green == cmax {
            2.0 + (blue - red) / delta
        } else {
            4.0 + (red - green) / delta
        };
        hue /= 6.0;
    }
    hue += h;
    while hue < 0.0 {
        hue += 1.0;
    }
    while hue > 1.0 {
        hue -= 1.0;
    }
    if s > 0.0 {
        saturation += (1.0 - saturation) * s;
    } else {
        saturation += saturation * s;
    }
    if l > 0.0 {
        luminance += (1.0 - luminance) * l;
    } else {
        luminance += luminance * l;
    }
    if saturation == 0.0 {
        let v = (luminance * 255.0) as i32;
        *r = v;
        *g = v;
        *b = v;
    } else {
        let m2 = if luminance <= 0.5 {
            luminance * (1.0 + saturation)
        } else {
            luminance + saturation - luminance * saturation
        };
        let m1 = 2.0 * luminance - m2;
        *r = hue2rgb(m1, m2, hue + 1.0 / 3.0);
        *g = hue2rgb(m1, m2, hue);
        *b = hue2rgb(m1, m2, hue - 1.0 / 3.0);
    }
}

fn layer_modulate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let hue = args.first().map(tjs2::ops::to_integer).unwrap_or(0) as f64 / 360.0;
    let sat = args.get(1).map(tjs2::ops::to_integer).unwrap_or(0) as f64 / 100.0;
    let lum = args.get(2).map(tjs2::ops::to_integer).unwrap_or(0) as f64 / 100.0;
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    let x0 = cx0.clamp(0, iw as i64) as usize;
    let y0 = cy0.clamp(0, ih as i64) as usize;
    let x1 = cx1.clamp(0, iw as i64) as usize;
    let y1 = cy1.clamp(0, ih as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * iw + x) * 4;
            if i + 4 > st.pixels.len() {
                continue;
            }
            let mut r = st.pixels[i] as i32;
            let mut g = st.pixels[i + 1] as i32;
            let mut b = st.pixels[i + 2] as i32;
            modulate_pixel(&mut r, &mut g, &mut b, hue, sat, lum);
            st.pixels[i] = r.clamp(0, 255) as u8;
            st.pixels[i + 1] = g.clamp(0, 255) as u8;
            st.pixels[i + 2] = b.clamp(0, 255) as u8;
        }
    }
    st.touch_image();
    drop(st);
    mark_modified(vm);
    Ok(Value::Void)
}

fn layer_noise(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let level = args.first().map(tjs2::ops::to_integer).unwrap_or(0) as f32;
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    let x0 = cx0.clamp(0, iw as i64) as usize;
    let y0 = cy0.clamp(0, ih as i64) as usize;
    let x1 = cx1.clamp(0, iw as i64) as usize;
    let y1 = cy1.clamp(0, ih as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * iw + x) * 4;
            if i + 4 > st.pixels.len() {
                continue;
            }
            for c in 0..3 {
                let n = ((rand_unit() - 0.5) * level) as i32;
                let v = st.pixels[i + c] as i32 + n;
                st.pixels[i + c] = v.clamp(0, 255) as u8;
            }
        }
    }
    st.touch_image();
    drop(st);
    mark_modified(vm);
    Ok(Value::Void)
}

fn layer_generate_white_noise(
    vm: &mut Vm,
    this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    let x0 = cx0.clamp(0, iw as i64) as usize;
    let y0 = cy0.clamp(0, ih as i64) as usize;
    let x1 = cx1.clamp(0, iw as i64) as usize;
    let y1 = cy1.clamp(0, ih as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * iw + x) * 4;
            if i + 4 > st.pixels.len() {
                continue;
            }
            let n = (rand_unit() * 255.0) as u8;
            st.pixels[i] = n;
            st.pixels[i + 1] = n;
            st.pixels[i + 2] = n;
        }
    }
    st.touch_image();
    drop(st);
    mark_modified(vm);
    Ok(Value::Void)
}

pub static MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "light",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(layer_light),
    },
    NativeMemberDef {
        name: "colorize",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(layer_colorize),
    },
    NativeMemberDef {
        name: "modulate",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(layer_modulate),
    },
    NativeMemberDef {
        name: "noise",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(layer_noise),
    },
    NativeMemberDef {
        name: "generateWhiteNoise",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(layer_generate_white_noise),
    },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerExImage.dll",
    register,
    unregister: None,
};
