//! Bitmap, Rect and ImageFunction native classes.

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::image_ops::{self, Clip};
use crate::classes::layer_core::layer_at;
use crate::classes::layer_methods::{arg_bool, arg_num, arg_real, load_graphic_with_mask};
use crate::classes::window::WindowState;
use crate::main::host::{arg, arg_i64, arg_str, host_handle};
use crate::render::{self, TextStyle};

// ---------------------------------------------------------------------------
// Bitmap
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct BitmapState {
    pub width: i64,
    pub height: i64,
    pub pixels: Vec<u8>,
    pub independent: bool,
    pub loading: bool,
    pub bpp: i64,
}

impl tjs2::NativeState for BitmapState {}

fn bitmap_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        let mut st = vm.native_state_mut::<BitmapState>(this)?;
        st.bpp = 32;
        return Ok(Value::Void);
    }
    if let Value::String(name) = &args[0] {
        let key = arg_num(args, 1, 0x1fffffff);
        return bitmap_load_impl(vm, this, &name.to_string(), key);
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let bpp = arg_num(args, 2, 32);
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    st.width = w;
    st.height = h;
    st.bpp = bpp;
    st.pixels = vec![0u8; (w * h * 4) as usize];
    Ok(Value::Void)
}

fn bitmap_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn bitmap_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<BitmapState>(this)?.width))
}
fn bitmap_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&val).max(0);
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    if st.width == w {
        return Ok(());
    }
    let h = st.height;
    let old = std::mem::take(&mut st.pixels);
    let mut np = vec![0u8; (w * h * 4) as usize];
    let cw = w.min(st.width);
    for y in 0..h.min(st.height) {
        for x in 0..cw {
            let si = ((y * st.width + x) * 4) as usize;
            let di = ((y * w + x) * 4) as usize;
            if si + 4 <= old.len() && di + 4 <= np.len() {
                np[di..di + 4].copy_from_slice(&old[si..si + 4]);
            }
        }
    }
    st.width = w;
    st.pixels = np;
    Ok(())
}
fn bitmap_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<BitmapState>(this)?.height))
}
fn bitmap_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&val).max(0);
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    if st.height == h {
        return Ok(());
    }
    let w = st.width;
    let old = std::mem::take(&mut st.pixels);
    let mut np = vec![0u8; (w * h * 4) as usize];
    for y in 0..h.min(st.height) {
        for x in 0..w {
            let si = ((y * st.width + x) * 4) as usize;
            let di = ((y * w + x) * 4) as usize;
            if si + 4 <= old.len() && di + 4 <= np.len() {
                np[di..di + 4].copy_from_slice(&old[si..si + 4]);
            }
        }
    }
    st.height = h;
    st.pixels = np;
    Ok(())
}

fn bitmap_load_impl(vm: &mut Vm, this: ObjId, name: &str, key: i64) -> Result<Value, TjsThrow> {
    let mut img = load_graphic_with_mask(vm, name)?;
    apply_colorkey(&mut img, key);
    let w = img.width as i64;
    let h = img.height as i64;
    {
        let mut st = vm.native_state_mut::<BitmapState>(this)?;
        st.width = w;
        st.height = h;
        st.pixels = img.pixels;
        st.bpp = 32;
    }
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(id) = dict {
        vm.put_prop(id, "width", Value::Integer(w));
        vm.put_prop(id, "height", Value::Integer(h));
    }
    Ok(dict)
}

fn apply_colorkey(img: &mut crate::media::image::ImageRgba, key: i64) {
    let key = key as u32;
    if key == 0x1fffffff {
        return;
    }
    let mut transparent_rgb: Option<[u8; 3]> = None;
    if key == 0x01ffffff {
        let mut counts: std::collections::HashMap<(u8, u8, u8), usize> = std::collections::HashMap::new();
        for x in 0..img.width {
            let i = (x * 4) as usize;
            if i + 4 <= img.pixels.len() && img.pixels[i + 3] != 0 {
                *counts.entry((img.pixels[i], img.pixels[i + 1], img.pixels[i + 2])).or_insert(0) += 1;
            }
        }
        if let Some((c, _)) = counts.into_iter().max_by_key(|(_, n)| *n) {
            transparent_rgb = Some([c.0, c.1, c.2]);
        }
    } else if (key & 0x03000000) == 0x03000000 {
        return;
    } else if (key & 0x04000000) == 0x04000000 {
        let kr = ((key >> 16) & 0xff) as i32;
        let kg = ((key >> 8) & 0xff) as i32;
        let kb = (key & 0xff) as i32;
        for p in img.pixels.chunks_exact_mut(4) {
            let d = ((p[0] as i32 - kr).abs())
                .max((p[1] as i32 - kg).abs())
                .max((p[2] as i32 - kb).abs());
            p[3] = ((d.min(255) as u32 * p[3] as u32) / 255) as u8;
        }
        return;
    } else {
        transparent_rgb = Some([
            ((key >> 16) & 0xff) as u8,
            ((key >> 8) & 0xff) as u8,
            (key & 0xff) as u8,
        ]);
    }
    if let Some([kr, kg, kb]) = transparent_rgb {
        for p in img.pixels.chunks_exact_mut(4) {
            if p[0] == kr && p[1] == kg && p[2] == kb {
                p[3] = 0;
            } else if p[3] != 0 {
                p[3] = 255;
            }
        }
    }
}

fn bitmap_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let key = arg_num(args, 1, 0x1fffffff);
    bitmap_load_impl(vm, this, &name, key)
}

fn bitmap_load_async(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let key = arg_num(args, 1, 0x1fffffff);
    // Decode immediately, then notify the action owner asynchronously via
    // the immediate callback "onLoaded" (there is no separate loader thread).
    bitmap_load_impl(vm, this, &name, key)?;
    let owner = vm.native_state::<BitmapState>(this).ok().map(|_| ());
    let _ = owner;
    let action_owner = match vm.native_state::<crate::classes::window::WindowState>(this) {
        Ok(_) => Some(this),
        Err(_) => crate::main::host::host_handle(vm).and_then(|h| h.borrow().main_window),
    };
    if let Some(win) = action_owner {
        let ev = crate::classes::window::make_event(
            vm,
            "onLoaded",
            this,
            &[("owner", Value::Object(this))],
        );
        let _ = vm.invoke_member(win, "action", vec![ev]);
    }
    Ok(Value::Void)
}

pub fn bitmap_load_header(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    match crate::classes::layer_methods::read_image_header_size(vm, &name) {
        Some((w, h)) => {
            let d = tjs2::new_dictionary(vm);
            if let Value::Object(id) = d {
                vm.put_prop(id, "width", Value::Integer(w));
                vm.put_prop(id, "height", Value::Integer(h));
            }
            Ok(d)
        }
        None => Ok(Value::Void),
    }
}

fn bitmap_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    st.width = w;
    st.height = h;
    st.pixels = vec![0u8; (w * h * 4) as usize];
    Ok(Value::Void)
}

fn bitmap_copy_from(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let Some(src) = args[0].as_object() else {
        return Err(TjsThrow::error("invalid parameter"));
    };
    let (px, w, h) = {
        let s = vm
            .native_state::<BitmapState>(src)
            .map_err(|_| TjsThrow::error("invalid parameter"))?;
        (s.pixels.clone(), s.width, s.height)
    };
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    st.width = w;
    st.height = h;
    st.pixels = px;
    Ok(Value::Void)
}

fn bitmap_save(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let typ = if args.len() >= 2 && !args[1].is_void() {
        arg_str(args, 1).to_lowercase()
    } else {
        "bmp".to_string()
    };
    let (px, w, h) = {
        let st = vm.native_state::<BitmapState>(this)?;
        (st.pixels.clone(), st.width as u32, st.height as u32)
    };
    let data = encode_bitmap(&px, w, h, &typ)?;
    let hd = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    crate::main::plugin::storage_write_vm(vm, &name, &data).map_err(TjsThrow::error)?;
    Ok(Value::Void)
}

fn encode_bitmap(px: &[u8], w: u32, h: u32, typ: &str) -> Result<Vec<u8>, TjsThrow> {
    if typ.starts_with("png") {
        let rgba = image::RgbaImage::from_raw(w, h, px.to_vec())
            .ok_or_else(|| TjsThrow::error("invalid image buffer"))?;
        let mut out = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(enc, &rgba, w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
        return Ok(out);
    }
    if typ.starts_with("jpg") || typ.starts_with("jpeg") {
        let rgba = image::RgbaImage::from_raw(w, h, px.to_vec())
            .ok_or_else(|| TjsThrow::error("invalid image buffer"))?;
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        enc.encode_image(&rgb).map_err(|e| TjsThrow::error(e.to_string()))?;
        return Ok(out);
    }
    let depth: u32 = typ
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(32);
    let bpp = if depth <= 24 { 24u16 } else { 32u16 };
    let bytes_pp = (bpp / 8) as usize;
    let row_stride = ((w as usize * bytes_pp + 3) & !3).max(4);
    let pixel_size = row_stride * h as usize;
    let file_size = 54 + pixel_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&bpp.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_size as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h as usize).rev() {
        let mut row = Vec::with_capacity(row_stride);
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            row.push(px[i + 2]);
            row.push(px[i + 1]);
            row.push(px[i]);
            if bytes_pp == 4 {
                row.push(px[i + 3]);
            }
        }
        row.resize(row_stride, 0);
        out.extend_from_slice(&row);
    }
    Ok(out)
}

fn bitmap_get_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<BitmapState>(this)?;
    if st.loading {
        return Err(TjsThrow::error("currently async loading bitmap"));
    }
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return Err(TjsThrow::error("out of rectangle"));
    }
    let i = ((y * st.width + x) * 4) as usize;
    if i + 4 > st.pixels.len() {
        return Ok(Value::Integer(0));
    }
    let v = ((st.pixels[i] as i64) << 16)
        | ((st.pixels[i + 1] as i64) << 8)
        | st.pixels[i + 2] as i64;
    Ok(Value::Integer(v))
}

fn bitmap_set_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let color = arg_i64(args, 2) as u32;
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return Err(TjsThrow::error("out of rectangle"));
    }
    let i = ((y * st.width + x) * 4) as usize;
    if i + 4 <= st.pixels.len() {
        st.pixels[i] = ((color >> 16) & 0xff) as u8;
        st.pixels[i + 1] = ((color >> 8) & 0xff) as u8;
        st.pixels[i + 2] = (color & 0xff) as u8;
    }
    Ok(Value::Void)
}

fn bitmap_get_mask_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<BitmapState>(this)?;
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return Err(TjsThrow::error("out of rectangle"));
    }
    let i = ((y * st.width + x) * 4 + 3) as usize;
    Ok(Value::Integer(st.pixels.get(i).copied().unwrap_or(0) as i64))
}

fn bitmap_set_mask_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let mask = arg_i64(args, 2);
    let mut st = vm.native_state_mut::<BitmapState>(this)?;
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return Err(TjsThrow::error("out of rectangle"));
    }
    let i = ((y * st.width + x) * 4 + 3) as usize;
    if i < st.pixels.len() {
        st.pixels[i] = (mask & 0xff) as u8;
    }
    Ok(Value::Void)
}

fn bitmap_get_independent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<BitmapState>(this)?.independent))
}
fn bitmap_set_independent(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<BitmapState>(this)?.independent = tjs2::ops::truthy(&val);
    Ok(())
}

fn bitmap_get_buffer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BitmapState>(this)?;
    if st.loading {
        return Err(TjsThrow::error("currently async loading bitmap"));
    }
    Ok(Value::Integer(0))
}
fn bitmap_get_buffer_pitch(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BitmapState>(this)?;
    if st.loading {
        return Err(TjsThrow::error("currently async loading bitmap"));
    }
    Ok(Value::Integer(st.width * 4))
}
fn bitmap_get_loading(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(if vm.native_state::<BitmapState>(this)?.loading { 1 } else { 0 }))
}

native_class! {
    class BitmapImpl: BITMAP_CLASS {
        name: "Bitmap";
        state: BitmapState;
        construct: bitmap_construct;
        members: {
            (method "finalize" => bitmap_noop),
            (method "getPixel" => bitmap_get_pixel),
            (method "setPixel" => bitmap_set_pixel),
            (method "getMaskPixel" => bitmap_get_mask_pixel),
            (method "setMaskPixel" => bitmap_set_mask_pixel),
            (method "independ" => bitmap_noop),
            (method "setSize" => bitmap_set_size),
            (method "copyFrom" => bitmap_copy_from),
            (method "save" => bitmap_save),
            (method "load" => bitmap_load),
            (method "loadAsync" => bitmap_load_async),
            (method "onLoaded" => bitmap_noop),
            (static method "loadHeader" => bitmap_load_header),
            (static method "getSaveOption" => get_save_option),
            (getter "width" => bitmap_get_width),
            (setter "width" => bitmap_set_width),
            (getter "height" => bitmap_get_height),
            (setter "height" => bitmap_set_height),
            (getter "buffer" => bitmap_get_buffer),
            (getter "bufferForWrite" => bitmap_get_buffer),
            (getter "bufferPitch" => bitmap_get_buffer_pitch),
            (getter "loading" => bitmap_get_loading),
        }
    }
}

pub fn get_save_option(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let typ = args.first().map(tjs2::ops::to_string).unwrap_or_default().to_lowercase();
    let d = tjs2::new_dictionary(vm);
    if let Value::Object(id) = d {
        let mut supported = false;
        if typ.starts_with("bmp") {
            let rest: String = typ.chars().filter(|c| c.is_ascii_digit()).collect();
            let depth: i64 = rest.parse().unwrap_or(32);
            if depth == 24 || depth == 32 {
                supported = true;
                vm.put_prop(id, "bpp", Value::Integer(depth));
            }
        } else if typ.starts_with("png") {
            supported = true;
            vm.put_prop(id, "bpp", Value::Integer(32));
        } else if typ.starts_with("jpg") || typ.starts_with("jpeg") {
            supported = true;
            vm.put_prop(id, "bpp", Value::Integer(24));
            vm.put_prop(id, "quality", Value::Integer(90));
        }
        if !supported {
            return Ok(Value::Void);
        }
    }
    Ok(d)
}

// ---------------------------------------------------------------------------
// Rect
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct RectState {
    pub left: i64,
    pub top: i64,
    pub right: i64,
    pub bottom: i64,
}

impl tjs2::NativeState for RectState {}

pub fn new_rect_value(vm: &mut Vm, l: i64, t: i64, r: i64, b: i64) -> Value {
    let state = RectState {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    match vm.new_native_instance(&RECT_CLASS, Box::new(state)) {
        Ok(id) => Value::Object(id),
        Err(_) => Value::Void,
    }
}

pub fn rect_of(vm: &Vm, v: &Value) -> Option<RectState> {
    let id = v.as_object()?;
    vm.native_state::<RectState>(id).ok().cloned()
}

fn rect_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let l = arg_i64(args, 0);
    let t = arg_i64(args, 1);
    let r = if args.len() >= 3 { arg_i64(args, 2) } else { l };
    let b = if args.len() >= 4 { arg_i64(args, 3) } else { t };
    let mut st = vm.native_state_mut::<RectState>(this)?;
    st.left = l;
    st.top = t;
    st.right = r;
    st.bottom = b;
    Ok(Value::Void)
}

fn rect_get_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RectState>(this)?.left))
}
fn rect_set_left(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectState>(this)?.left = tjs2::ops::to_integer(&v);
    Ok(())
}
fn rect_get_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RectState>(this)?.top))
}
fn rect_set_top(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectState>(this)?.top = tjs2::ops::to_integer(&v);
    Ok(())
}
fn rect_get_right(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RectState>(this)?.right))
}
fn rect_set_right(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectState>(this)?.right = tjs2::ops::to_integer(&v);
    Ok(())
}
fn rect_get_bottom(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RectState>(this)?.bottom))
}
fn rect_set_bottom(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectState>(this)?.bottom = tjs2::ops::to_integer(&v);
    Ok(())
}
fn rect_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectState>(this)?;
    Ok(Value::Integer(st.right - st.left))
}
fn rect_set_width(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    let w = tjs2::ops::to_integer(&v);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.right = st.left + w;
    Ok(())
}
fn rect_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectState>(this)?;
    Ok(Value::Integer(st.bottom - st.top))
}
fn rect_set_height(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    let h = tjs2::ops::to_integer(&v);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.bottom = st.top + h;
    Ok(())
}

fn rect_is_empty(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectState>(this)?;
    Ok(Value::bool(st.left >= st.right || st.top >= st.bottom))
}
fn rect_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0);
    let h = arg_i64(args, 1);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.right = st.left + w;
    st.bottom = st.top + h;
    Ok(Value::Void)
}
fn rect_set_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state_mut::<RectState>(this)?;
    let w = st.right - st.left;
    let h = st.bottom - st.top;
    st.left = x;
    st.top = y;
    st.right = x + w;
    st.bottom = y + h;
    Ok(Value::Void)
}
fn rect_add_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.left += x;
    st.right += x;
    st.top += y;
    st.bottom += y;
    Ok(Value::Void)
}
fn rect_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<RectState>(this)?;
    st.left = 0;
    st.top = 0;
    st.right = 0;
    st.bottom = 0;
    Ok(Value::Void)
}
fn rect_set(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let l = arg_i64(args, 0);
    let t = arg_i64(args, 1);
    let r = arg_i64(args, 2);
    let b = arg_i64(args, 3);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.left = l;
    st.top = t;
    st.right = r;
    st.bottom = b;
    Ok(Value::Void)
}

fn rect_clip(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| rect_of(vm, v)) else {
        return Ok(Value::Integer(0));
    };
    let mut st = vm.native_state_mut::<RectState>(this)?;
    let nl = st.left.max(src.left);
    let nt = st.top.max(src.top);
    let nr = st.right.min(src.right);
    let nb = st.bottom.min(src.bottom);
    if nl >= nr || nt >= nb {
        st.left = 0;
        st.top = 0;
        st.right = 0;
        st.bottom = 0;
        return Ok(Value::Integer(0));
    }
    st.left = nl;
    st.top = nt;
    st.right = nr;
    st.bottom = nb;
    Ok(Value::Integer(1))
}

fn rect_union(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| rect_of(vm, v)) else {
        return Ok(Value::Integer(0));
    };
    let mut st = vm.native_state_mut::<RectState>(this)?;
    let empty_self = st.left >= st.right || st.top >= st.bottom;
    let empty_src = src.left >= src.right || src.top >= src.bottom;
    if empty_self && empty_src {
        return Ok(Value::Integer(0));
    }
    if empty_self {
        *st = src;
        return Ok(Value::Integer(1));
    }
    if empty_src {
        return Ok(Value::Integer(0));
    }
    st.left = st.left.min(src.left);
    st.top = st.top.min(src.top);
    st.right = st.right.max(src.right);
    st.bottom = st.bottom.max(src.bottom);
    Ok(Value::Integer(1))
}

fn rect_intersects(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| rect_of(vm, v)) else {
        return Ok(Value::Integer(0));
    };
    let st = vm.native_state::<RectState>(this)?;
    let hit = st.left < src.right && src.left < st.right && st.top < src.bottom && src.top < st.bottom;
    Ok(Value::Integer(if hit { 1 } else { 0 }))
}

fn rect_included(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| rect_of(vm, v)) else {
        return Ok(Value::Integer(0));
    };
    let st = vm.native_state::<RectState>(this)?;
    let inside = src.left >= st.left && src.top >= st.top && src.right <= st.right && src.bottom <= st.bottom;
    Ok(Value::Integer(if inside { 1 } else { 0 }))
}

fn rect_included_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<RectState>(this)?;
    let inside = x >= st.left && y >= st.top && x < st.right && y < st.bottom;
    Ok(Value::Integer(if inside { 1 } else { 0 }))
}

fn rect_equal(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| rect_of(vm, v)) else {
        return Ok(Value::Integer(0));
    };
    let st = vm.native_state::<RectState>(this)?;
    let eq = st.left == src.left && st.top == src.top && st.right == src.right && st.bottom == src.bottom;
    Ok(Value::Integer(if eq { 1 } else { 0 }))
}

fn rect_get_native_array(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectState>(this)?.clone();
    Ok(tjs2::new_array(
        vm,
        vec![
            Value::Integer(st.left),
            Value::Integer(st.top),
            Value::Integer(st.right),
            Value::Integer(st.bottom),
        ],
    ))
}

native_class! {
    class RectImpl: RECT_CLASS {
        name: "Rect";
        state: RectState;
        construct: rect_construct;
        members: {
            (method "finalize" => bitmap_noop),
            (method "isEmpty" => rect_is_empty),
            (method "setSize" => rect_set_size),
            (method "setOffset" => rect_set_offset),
            (method "addOffset" => rect_add_offset),
            (method "clear" => rect_clear),
            (method "set" => rect_set),
            (method "clip" => rect_clip),
            (method "union" => rect_union),
            (method "intersects" => rect_intersects),
            (method "included" => rect_included),
            (method "includedPos" => rect_included_pos),
            (method "equal" => rect_equal),
            (getter "width" => rect_get_width),
            (setter "width" => rect_set_width),
            (getter "height" => rect_get_height),
            (setter "height" => rect_set_height),
            (getter "left" => rect_get_left),
            (setter "left" => rect_set_left),
            (getter "top" => rect_get_top),
            (setter "top" => rect_set_top),
            (getter "right" => rect_get_right),
            (setter "right" => rect_set_right),
            (getter "bottom" => rect_get_bottom),
            (setter "bottom" => rect_set_bottom),
            (getter "nativeArray" => rect_get_native_array),
        }
    }
}

// ---------------------------------------------------------------------------
// ImageFunction (static utility class operating on Bitmap objects)
// ---------------------------------------------------------------------------

fn if_target(vm: &Vm, v: &Value) -> Result<(ObjId, Vec<u8>, i64, i64), TjsThrow> {
    let id = v
        .as_object()
        .ok_or_else(|| TjsThrow::error("invalid parameter"))?;
    let st = vm
        .native_state::<BitmapState>(id)
        .map_err(|_| TjsThrow::error("invalid parameter"))?;
    Ok((id, st.pixels.clone(), st.width, st.height))
}

fn if_write(vm: &mut Vm, id: ObjId, px: Vec<u8>) {
    if let Ok(mut st) = vm.native_state_mut::<BitmapState>(id) {
        st.pixels = px;
    }
}

fn if_rect_arg(vm: &Vm, args: &[Value], i: usize, def: (i64, i64, i64, i64)) -> (i64, i64, i64, i64) {
    match args.get(i).and_then(|v| rect_of(vm, v)) {
        Some(r) => (r.left, r.top, r.right, r.bottom),
        None => def,
    }
}

fn if_operate_affine(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 11 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut dpx, dw, dh) = if_target(vm, &arg(args, 0))?;
    let (_sid, spx, sw, sh) = if_target(vm, &arg(args, 1))?;
    let a = arg_real(args, 2, 0.0);
    let b = arg_real(args, 3, 0.0);
    let c = arg_real(args, 8, 0.0);
    let d = arg_real(args, 7, 0.0);
    let e = arg_real(args, 7, 0.0);
    let _ = (e,);
    // x0/a, y0/b, x1/c, y1/d, x2/tx, y2/ty
    let y0 = arg_real(args, 3, 0.0);
    let x1 = arg_real(args, 4, 0.0);
    let y1 = arg_real(args, 5, 0.0);
    let x2 = arg_real(args, 6, 0.0);
    let y2 = arg_real(args, 7, 0.0);
    let srcrect = if_rect_arg(vm, args, 8, (0, 0, sw, sh));
    let cliprect = if_rect_arg(vm, args, 9, (0, 0, dw, dh));
    let affine = arg_bool(args, 10, true);
    let mut mode = arg_num(args, 11, 2);
    if mode == 128 {
        mode = 2;
    }
    let face_raw = arg_num(args, 12, 0);
    let face = if face_raw == 1 || face_raw == 4 { face_raw } else { 0 };
    let opa = arg_num(args, 13, 255);
    let stype = arg_num(args, 14, 0);
    let hda = arg_bool(args, 15, false);
    let method = crate::render::layer_blend::method_from_operation_mode(mode, face)
        .unwrap_or(crate::render::layer_blend::BltMethod::AlphaOnAlpha);
    let mat = if affine {
        // a, b(=y0), c(=x1), d(=y1), tx(=x2), ty(=y2) according to original layout
        [a, y0, x1, y1, x2, y2]
    } else {
        render::matrix_from_points(srcrect, (a, y0), (x1, y1), (x2, y2))
    };
    let mut sc = spx.clone();
    let _ = &mut sc;
    image_ops::affine_rect(
        &mut dpx,
        dw,
        dh,
        Some(cliprect),
        cliprect,
        &spx,
        sw,
        sh,
        srcrect,
        mat,
        method,
        opa,
        stype,
        false,
        hda,
    );
    if_write(vm, did, dpx);
    Ok(Value::Void)
}

fn if_operate_rect(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 6 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut dpx, dw, dh) = if_target(vm, &arg(args, 0))?;
    let dx = arg_i64(args, 1);
    let dy = arg_i64(args, 2);
    let (_sid, spx, sw, sh) = if_target(vm, &arg(args, 3))?;
    let srect = if_rect_arg(vm, args, 4, (0, 0, sw, sh));
    let clip = if_rect_arg(vm, args, 5, (0, 0, dw, dh));
    let mut mode = arg_num(args, 6, 2);
    if mode == 128 {
        mode = 2;
    }
    let face_raw = arg_num(args, 7, 0);
    let face = if face_raw == 1 || face_raw == 4 { face_raw } else { 0 };
    let opa = arg_num(args, 8, 255);
    let hda = arg_bool(args, 9, false);
    let method = crate::render::layer_blend::method_from_operation_mode(mode, face)
        .unwrap_or(crate::render::layer_blend::BltMethod::AlphaOnAlpha);
    image_ops::operate_rect(
        &mut dpx,
        dw,
        dh,
        Some(clip),
        dx,
        dy,
        &spx,
        sw,
        sh,
        srect.0,
        srect.1,
        srect.2 - srect.0,
        srect.3 - srect.1,
        method,
        opa,
        hda,
    );
    if_write(vm, did, dpx);
    Ok(Value::Void)
}

fn if_operate_stretch(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut dpx, dw, dh) = if_target(vm, &arg(args, 0))?;
    let (_sid, spx, sw, sh) = if_target(vm, &arg(args, 1))?;
    let dstrect = if_rect_arg(vm, args, 2, (0, 0, dw, dh));
    let srcrect = if_rect_arg(vm, args, 3, (0, 0, sw, sh));
    let clip = if_rect_arg(vm, args, 4, (0, 0, dw, dh));
    let mut mode = arg_num(args, 5, 2);
    if mode == 128 {
        mode = 2;
    }
    let face_raw = arg_num(args, 6, 0);
    let face = if face_raw == 1 || face_raw == 4 { face_raw } else { 0 };
    let opa = arg_num(args, 7, 255);
    let stype = arg_num(args, 8, 0);
    let hda = arg_bool(args, 9, false);
    let method = crate::render::layer_blend::method_from_operation_mode(mode, face)
        .unwrap_or(crate::render::layer_blend::BltMethod::AlphaOnAlpha);
    image_ops::stretch_rect(
        &mut dpx,
        dw,
        dh,
        Some(clip),
        (dstrect.0, dstrect.1, dstrect.2 - dstrect.0, dstrect.3 - dstrect.1),
        &spx,
        sw,
        sh,
        (srcrect.0, srcrect.1, srcrect.2 - srcrect.0, srcrect.3 - srcrect.1),
        method,
        opa,
        stype,
        hda,
    );
    if_write(vm, did, dpx);
    Ok(Value::Void)
}

fn if_flip_lr(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let r = if_rect_arg(vm, args, 1, (0, 0, w, h));
    let (l, t, rr, b) = (r.0.max(0), r.1.max(0), r.2.min(w), r.3.min(h));
    if l < rr && t < b {
        for y in t..b {
            for x in 0..(rr - l) / 2 {
                let a = ((y * w + l + x) * 4) as usize;
                let bb = ((y * w + rr - 1 - x) * 4) as usize;
                for c in 0..4 {
                    px.swap(a + c, bb + c);
                }
            }
        }
    }
    if_write(vm, did, px);
    Ok(new_rect_value(vm, r.0, r.1, r.2, r.3))
}

fn if_flip_ud(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let r = if_rect_arg(vm, args, 1, (0, 0, w, h));
    let (l, t, rr, b) = (r.0.max(0), r.1.max(0), r.2.min(w), r.3.min(h));
    if l < rr && t < b {
        for y in 0..(b - t) / 2 {
            for x in l..rr {
                let a = (((t + y) * w + x) * 4) as usize;
                let bb = (((b - 1 - y) * w + x) * 4) as usize;
                for c in 0..4 {
                    px.swap(a + c, bb + c);
                }
            }
        }
    }
    if_write(vm, did, px);
    Ok(new_rect_value(vm, r.0, r.1, r.2, r.3))
}

fn if_adjust_gamma(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    if args.len() == 1 {
        return Ok(Value::Void);
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let rg = arg_real(args, 1, 1.0);
    let rf = arg_real(args, 2, 0.0);
    let rc = arg_real(args, 3, 255.0);
    let gg = arg_real(args, 4, 1.0);
    let gf = arg_real(args, 5, 0.0);
    let gc = arg_real(args, 6, 255.0);
    let bg = arg_real(args, 7, 1.0);
    let bf = arg_real(args, 8, 0.0);
    let bc = arg_real(args, 9, 255.0);
    image_ops::adjust_gamma(
        &mut px,
        w as usize,
        h as usize,
        (rg, rf, rc),
        (gg, gf, gc),
        (bg, bf, bc),
    );
    if_write(vm, did, px);
    Ok(new_rect_value(vm, 0, 0, w, h))
}

fn if_do_box_blur(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let hx = arg_num(args, 1, 1).max(0);
    let hy = arg_num(args, 2, 1).max(0);
    let _r = if_rect_arg(vm, args, 3, (0, 0, w, h));
    let _isalpha = arg_bool(args, 4, true);
    image_ops::box_blur(&mut px, w as usize, h as usize, hx, hy);
    if_write(vm, did, px);
    Ok(new_rect_value(vm, 0, 0, w, h))
}

fn if_do_gray_scale(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    image_ops::grayscale(&mut px);
    if_write(vm, did, px);
    Ok(new_rect_value(vm, 0, 0, w, h))
}

fn if_fill_rect(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let color = arg_i64(args, 1) as u32;
    let r = if_rect_arg(vm, args, 2, (0, 0, w, h));
    let _isalpha = arg_bool(args, 3, true);
    let clip = if_rect_arg(vm, args, 4, (0, 0, w, h));
    image_ops::fill_rect_argb(
        &mut px,
        w,
        h,
        Some(clip),
        r.0,
        r.1,
        r.2 - r.0,
        r.3 - r.1,
        color,
    );
    if_write(vm, did, px);
    Ok(Value::Void)
}

fn if_color_rect(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let color = arg_i64(args, 1) as u32;
    let opa = arg_num(args, 2, 255);
    let r = if_rect_arg(vm, args, 3, (0, 0, w, h));
    let _face = arg_num(args, 4, 0);
    let clip = if_rect_arg(vm, args, 5, (0, 0, w, h));
    if opa >= 0 {
        image_ops::fill_color_alpha(
            &mut px,
            w,
            h,
            Some(clip),
            r.0,
            r.1,
            r.2 - r.0,
            r.3 - r.1,
            color,
            opa,
        );
    } else {
        image_ops::remove_const_opacity(
            &mut px,
            w,
            h,
            Some(clip),
            r.0,
            r.1,
            r.2 - r.0,
            r.3 - r.1,
            -opa,
        );
    }
    if_write(vm, did, px);
    Ok(Value::Void)
}

fn if_draw_text(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 6 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let (did, mut px, w, h) = if_target(vm, &arg(args, 0))?;
    let font_val = arg(args, 1);
    let fid = font_val
        .as_object()
        .ok_or_else(|| TjsThrow::error("invalid parameter"))?;
    let fstate = vm
        .native_state::<crate::classes::font::FontState>(fid)
        .cloned()
        .map_err(|_| TjsThrow::error("invalid parameter"))?;
    let host = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    {
        let mut hb = host.borrow_mut();
        crate::classes::font::ensure_face_loaded(&mut hb, &fstate.face);
    }
    let hb = host.borrow();
    let Some(lf) = crate::classes::font::pick_font(&hb, &fstate.face) else {
        return Ok(Value::Void);
    };
    let prerender = crate::classes::font::prerender_for(&hb, &fstate);
    let x = arg_i64(args, 2);
    let y = arg_i64(args, 3);
    let text = arg_str(args, 4);
    let color = arg_i64(args, 5) as u32;
    let opa = arg_num(args, 6, 255);
    let aa = arg_bool(args, 7, true);
    let face_raw = arg_num(args, 8, 0);
    let dest_face = if face_raw == 1 || face_raw == 4 { face_raw } else { 0 };
    if dest_face == 4 && opa < 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let shadowlevel = arg_num(args, 9, 0);
    let shadowcolor = arg_num(args, 10, 0) as u32;
    let shadowwidth = arg_num(args, 11, 0);
    let shadowofsx = arg_num(args, 12, 0);
    let shadowofsy = arg_num(args, 13, 0);
    let _hda = arg_bool(args, 14, false);
    let clip = if_rect_arg(vm, args, 15, (0, 0, w, h));
    let mut ts = TextStyle::simple(&lf.font, fstate.pixel_size(), color, opa.max(0).min(255) as u32);
    ts.fallback = crate::classes::font::default_font(&hb).map(|f| &f.font);
    ts.color = image_ops::actual_color(color);
    ts.opacity = opa;
    ts.antialias = aa;
    ts.bold = fstate.bold;
    ts.italic = fstate.italic;
    ts.vertical = false;
    ts.angle = fstate.angle;
    ts.strikeout = fstate.strikeout;
    ts.underline = fstate.underline;
    ts.dest_face = dest_face;
    ts.shadow_level = shadowlevel;
    ts.shadow_color = image_ops::actual_color(shadowcolor);
    ts.shadow_width = shadowwidth;
    ts.shadow_ofs_x = shadowofsx;
    ts.shadow_ofs_y = shadowofsy;
    render::draw_text_ex(
        &mut px,
        w.max(0) as usize,
        h.max(0) as usize,
        Some(clip),
        x,
        y,
        &text,
        &ts,
        prerender.as_deref(),
    );
    drop(hb);
    if_write(vm, did, px);
    Ok(Value::Void)
}

fn if_draw_glyph(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    // Reuse drawText implementation: bmp, x, y, glyph, color...
    let bmp = arg(args, 0);
    let fid = crate::classes::layer_methods::new_default_font_value(vm)?;
    let mut new_args = vec![bmp, fid, arg(args, 1), arg(args, 2)];
    if let Value::Object(gid) = arg(args, 3) {
        let t = vm.get_property(gid, "text").unwrap_or(Value::Void);
        new_args.push(if t.is_void() { arg(args, 3) } else { t });
    } else {
        new_args.push(arg(args, 3));
    }
    new_args.push(arg(args, 4));
    for i in 5..args.len() {
        new_args.push(arg(args, i));
    }
    if_draw_text(vm, _this, &new_args)
}

native_class! {
    class ImageFunctionImpl: IMAGE_FUNCTION_CLASS {
        name: "ImageFunction";
        state: ();
        members: {
            (method "finalize" => bitmap_noop),
            (static method "operateAffine" => if_operate_affine),
            (static method "operateRect" => if_operate_rect),
            (static method "operateStretch" => if_operate_stretch),
            (static method "flipLR" => if_flip_lr),
            (static method "flipUD" => if_flip_ud),
            (static method "adjustGamma" => if_adjust_gamma),
            (static method "doBoxBlur" => if_do_box_blur),
            (static method "doGrayScale" => if_do_gray_scale),
            (static method "fillRect" => if_fill_rect),
            (static method "colorRect" => if_color_rect),
            (static method "drawText" => if_draw_text),
            (static method "drawGlyph" => if_draw_glyph),
        }
    }
}

// Keep imports referenced for future extensions.
#[allow(dead_code)]
fn _unused(vm: &mut Vm, id: ObjId) {
    let _ = layer_at(vm, id, 0, 0);
    let _ = vm.native_state::<WindowState>(id);
    let _: Option<Clip> = None;
}
