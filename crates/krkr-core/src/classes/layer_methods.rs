//! Layer method implementations (geometry, drawing, order, transitions, focus).

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::classes::font::{layer_font_state, pick_font};
use crate::classes::image_ops::{self, Clip};
use crate::classes::layer_core::{
    abs_origin, complete_transition, dispatch_layer_event,
    get_most_front_child_at, node_enabled, search_first_focusable, set_focus_to, set_mode_layer, remove_mode_layer, root_of, LayerState, LayerTransition,
    get_next_focusable_candidate, get_prev_focusable_candidate,
};
use crate::classes::window::WindowState;
use crate::main::host::{arg, arg_i64, arg_str, host_handle};
use crate::render::{self, TextStyle};
use crate::filesystem::storage::decode_image_bytes;

pub fn mark_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

pub fn arg_num(args: &[Value], i: usize, default: i64) -> i64 {
    match args.get(i) {
        None | Some(Value::Void) => default,
        Some(v) => tjs2::ops::to_integer(v),
    }
}

pub fn arg_real(args: &[Value], i: usize, default: f64) -> f64 {
    match args.get(i) {
        None | Some(Value::Void) => default,
        Some(v) => tjs2::ops::to_real(v),
    }
}

pub fn arg_bool(args: &[Value], i: usize, default: bool) -> bool {
    match args.get(i) {
        None | Some(Value::Void) => default,
        Some(v) => tjs2::ops::truthy(v),
    }
}

/// Registered graphic extensions used to auto-fill a missing extension
/// (original `_graphicAutoExtList`, in search order).
const GRAPHIC_AUTO_EXTS: [&str; 11] = [
    ".pvr", ".webp", ".bmp", ".dib", ".jpeg", ".jpg", ".jif", ".png", ".tlg", ".tlg5", ".tlg6",
];

fn split_graphic_ext(name: &str) -> (&str, &str) {
    let base_start = name.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    match name[base_start..].rfind('.') {
        Some(rel) => {
            let dot = base_start + rel;
            (&name[..dot], &name[dot..])
        }
        None => (name, ""),
    }
}

fn read_graphic_named(vm: &mut Vm, name: &str) -> Option<(String, Vec<u8>)> {
    if let Some(d) = crate::main::plugin::storage_read_vm(vm, name) {
        return Some((name.to_string(), d));
    }
    let (base, _ext) = split_graphic_ext(name);
    for ext in GRAPHIC_AUTO_EXTS {
        let cand = format!("{}{}", base, ext);
        if let Some(d) = crate::main::plugin::storage_read_vm(vm, &cand) {
            return Some((cand, d));
        }
    }
    None
}

/// Find the optional `<name>_m` mask graphic for a graphic name
/// (original `TVPNormalizeGraphicNames` mask search).
fn read_mask_storage(vm: &mut Vm, graphic_name: &str) -> Option<Vec<u8>> {
    let (base, ext) = split_graphic_ext(graphic_name);
    if !ext.is_empty() {
        let cand = format!("{}_m{}", base, ext);
        if let Some(d) = crate::main::plugin::storage_read_vm(vm, &cand) {
            return Some(d);
        }
    }
    let stem = format!("{}_m", base);
    for ext in GRAPHIC_AUTO_EXTS {
        let cand = format!("{}{}", stem, ext);
        if let Some(d) = crate::main::plugin::storage_read_vm(vm, &cand) {
            return Some(d);
        }
    }
    None
}

/// Find the optional `<name>_p` province map graphic (original
/// `TVPNormalizeGraphicNames` province search: the base extension is removed
/// and `_p` is matched against the registered graphic extension list).
fn read_province_storage(vm: &mut Vm, graphic_name: &str) -> Option<Vec<u8>> {
    let (base, _ext) = split_graphic_ext(graphic_name);
    let stem = format!("{}_p", base);
    for ext in GRAPHIC_AUTO_EXTS {
        let cand = format!("{}{}", stem, ext);
        if let Some(d) = crate::main::plugin::storage_read_vm(vm, &cand) {
            return Some(d);
        }
    }
    None
}

fn build_province(
    pimg: &crate::media::image::Image8,
    image_w: i64,
    image_h: i64,
) -> Result<(Vec<u8>, i64, i64), String> {
    let iw = pimg.width as i64;
    let ih = pimg.height as i64;
    if iw <= 0 || ih <= 0 {
        return Err("province image size mismatch".to_string());
    }
    // Original TVPLoadGraphicProvince requests dest size (MainImage w/h):
    // smaller source images are tiled to the desired size; larger ones keep
    // their size and then fail the size check.
    let mut bw = iw;
    let mut bh = ih;
    if image_w > 0 && bw < image_w {
        bw = image_w;
    }
    if image_h > 0 && bh < image_h {
        bh = image_h;
    }
    if bw != image_w || bh != image_h {
        return Err("province image size mismatch".to_string());
    }
    let mut province = vec![0u8; (bw * bh) as usize];
    for y in 0..bh {
        let sy = (y % ih) as usize;
        for x in 0..bw {
            let sx = (x % iw) as usize;
            province[(y * bw + x) as usize] = pimg.pixels[sy * iw as usize + sx];
        }
    }
    Ok((province, bw, bh))
}

/// Load a graphic the way `TVPLoadGraphic(..., glmNormal)` does: resolve the
/// storage name, decode it, and bind the optional `*_m` mask image into the
/// alpha channel (the mask luminance replaces alpha).
fn decode_image_host(vm: &mut Vm, data: &[u8]) -> Result<crate::media::image::ImageRgba, String> {
    match host_handle(vm) {
        Some(h) => {
            let r = h.borrow().storage.decode_image_bytes(data);
            r
        }
        None => decode_image_bytes(data),
    }
}

pub fn load_graphic_with_mask(vm: &mut Vm, name: &str) -> Result<crate::media::image::ImageRgba, TjsThrow> {
    let (_actual, data) = read_graphic_named(vm, name)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    let mut img = decode_image_host(vm, &data).map_err(TjsThrow::error)?;
    if let Some(mdata) = read_mask_storage(vm, name) {
        let mask = decode_image_host(vm, &mdata).map_err(TjsThrow::error)?;
        if mask.width != img.width || mask.height != img.height {
            return Err(TjsThrow::error("mask size mismatch"));
        }
        let n = (img.width as usize) * (img.height as usize);
        for i in 0..n {
            let o = i * 4;
            let r = mask.pixels[o] as u32;
            let g = mask.pixels[o + 1] as u32;
            let b = mask.pixels[o + 2] as u32;
            let gray = if r == g && g == b {
                r
            } else {
                (r * 299 + g * 587 + b * 114) / 1000
            };
            img.pixels[o + 3] = gray.min(255) as u8;
        }
    }
    Ok(img)
}

pub fn read_image_storage(vm: &mut Vm, name: &str) -> Option<Vec<u8>> {
    read_graphic_named(vm, name).map(|(_, d)| d)
}

pub fn read_image_header_size(vm: &mut Vm, name: &str) -> Option<(i64, i64)> {
    let data = read_image_storage(vm, name)?;
    let img = decode_image_host(vm, &data).ok()?;
    Some((img.width as i64, img.height as i64))
}

fn draw_face_of(st: &LayerState) -> i64 {
    crate::render::layer_blend::draw_face_of(st.face, st.layer_type)
}

fn face_drawable(face: i64) -> bool {
    face == crate::render::layer_blend::DF_ALPHA
        || face == crate::render::layer_blend::DF_OPAQUE
        || face == crate::render::layer_blend::DF_ADDALPHA
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

fn trace_layer_op(_op: &str, _vm: &Vm, _this: ObjId, _args: &[Value]) {}

pub fn layer_set_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let has_size = args.len() >= 4 && !args[2].is_void() && !args[3].is_void();
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.is_primary && (x != 0 || y != 0) {
        return Err(TjsThrow::error("cannot move primary layer"));
    }
    st.left = x;
    st.top = y;
    if has_size {
        let w = tjs2::ops::to_integer(&args[2]);
        let h = tjs2::ops::to_integer(&args[3]);
        if w < 0 || h < 0 {
            return Err(TjsThrow::error("invalid parameter"));
        }
        st.apply_set_size(w, h);
    }
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    st.apply_set_size(w, h);
    let primary = st.is_primary;
    if primary {
        if let Some(ws) = {
            let win = vm.native_state::<LayerState>(this).ok().and_then(|s| s.window);
            win.and_then(|w| vm.native_state_mut::<WindowState>(w).ok().map(|s| (s.inner_width, s.inner_height)))
        } {
            let _ = ws;
        }
    }
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_set_size_to_image_size(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (w, h) = (st.image_width, st.image_height);
    if w <= 0 || h <= 0 {
        return Err(TjsThrow::error("layer has no image"));
    }
    st.apply_set_size(w, h);
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_set_image_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if x > 0 || y > 0 || st.image_width + x < st.width || st.image_height + y < st.height {
        return Err(TjsThrow::error("invalid image position"));
    }
    st.image_left = x;
    st.image_top = y;
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_set_image_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0).max(0);
    let h = arg_i64(args, 1).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if w == 0 || h == 0 {
        return Err(TjsThrow::error("cannot create empty layer image"));
    }
    if w == st.image_width && h == st.image_height {
        return Ok(Value::Void);
    }
    st.apply_image_size(w, h);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_set_clip(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    if args.is_empty() || args[0].is_void() {
        st.reset_clip();
    } else {
        if args.len() < 4 {
            return Err(TjsThrow::error("too few arguments"));
        }
        st.set_clip_rect(
            arg_i64(args, 0),
            arg_i64(args, 1),
            arg_i64(args, 2),
            arg_i64(args, 3),
        );
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Image loading / saving / pixels
// ---------------------------------------------------------------------------

fn apply_color_key(img: &mut crate::media::image::ImageRgba, key: i64) {
    let key = key as u32;
    if key == 0x1fffffff {
        return; // clNone: keep alpha
    }
    let mut transparent_rgb: Option<[u8; 3]> = None;
    if key == 0x01ffffff {
        // clAdapt: most frequent colour in the top row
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
        // palette index key: palette support is not available; ignore
        return;
    } else if (key & 0x04000000) == 0x04000000 {
        // alpha matting with given colour
        let kr = ((key >> 16) & 0xff) as i32;
        let kg = ((key >> 8) & 0xff) as i32;
        let kb = (key & 0xff) as i32;
        for p in img.pixels.chunks_exact_mut(4) {
            let d = ((p[0] as i32 - kr).abs())
                .max((p[1] as i32 - kg).abs())
                .max((p[2] as i32 - kb).abs());
            let a = (d.min(255) as u32 * p[3] as u32) / 255;
            p[3] = a as u8;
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
            } else if p[3] == 0 {
                // keep transparent pixels
            } else {
                p[3] = 255;
            }
        }
    }
}

pub fn layer_load_images(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let key = arg_num(args, 1, 0x1fffffff);
    let province = read_province_storage(vm, &name);
    // Read the image bytes once: they are needed for both the decode and the
    // PNG placement chunks (previously the storage was read twice).
    let (actual, data) = read_graphic_named(vm, &name)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    // Repeated loads of the same graphic (shared UI parts) reuse the cached
    // decode; the layer still gets its own copy of the pixels below.
    let img_rc = match host_handle(vm) {
        Some(h) => h.borrow().storage.decode_image_cached(&actual, &data),
        None => decode_image_bytes(&data).map(std::rc::Rc::new),
    }
    .map_err(TjsThrow::error)?;
    let mut img = (*img_rc).clone();
    if let Some(mdata) = read_mask_storage(vm, &name) {
        let mask = decode_image_host(vm, &mdata).map_err(TjsThrow::error)?;
        if mask.width != img.width || mask.height != img.height {
            return Err(TjsThrow::error("mask size mismatch"));
        }
        let n = (img.width as usize) * (img.height as usize);
        for i in 0..n {
            let o = i * 4;
            let r = mask.pixels[o] as u32;
            let g = mask.pixels[o + 1] as u32;
            let b = mask.pixels[o + 2] as u32;
            let gray = if r == g && g == b {
                r
            } else {
                (r * 299 + g * 587 + b * 114) / 1000
            };
            img.pixels[o + 3] = gray.min(255) as u8;
        }
    }
    apply_color_key(&mut img, key);
    let w = img.width as i64;
    let h = img.height as i64;
    let province_img = match province {
        Some(data) => Some(
            crate::media::image::decode_image_province(&data)
                .map_err(|e| TjsThrow::error(e.to_string()))?,
        ),
        None => None,
    };
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.apply_image_size(w, h);
        st.pixels = img.pixels;
        st.image_width = w;
        st.image_height = h;
        st.touch_image();
        st.clip_enabled = false;
        st.has_province = false;
        st.province.clear();
        st.province_w = 0;
        st.province_h = 0;
        if let Some(pimg) = province_img {
            match build_province(&pimg, w, h) {
                Ok((prov, pw, ph)) => {
                    st.province = prov;
                    st.province_w = pw;
                    st.province_h = ph;
                    st.has_province = true;
                }
                Err(e) => {
                    return Err(TjsThrow::error(e));
                }
            }
        }
    }
    mark_render(vm);
    // Photoshop trims layer images on export and records where they belong on
    // the document in the PNG oFFs/vpAg chunks; scripts (expression diff
    // loading) position the patch from these instead of the image origin.
    let placement = crate::media::image::png_placement(&data);
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(id) = dict {
        vm.put_prop(id, "width", Value::Integer(w));
        vm.put_prop(id, "height", Value::Integer(h));
        if let Some(pl) = placement {
            vm.put_prop(id, "offs_x", Value::Integer(pl.offs_x));
            vm.put_prop(id, "offs_y", Value::Integer(pl.offs_y));
            vm.put_prop(
                id,
                "offs_unit",
                Value::string(if pl.unit_pixel { "pixel" } else { "unknown" }),
            );
            if let Some(vw) = pl.vpag_w {
                vm.put_prop(id, "vpag_w", Value::Integer(vw));
            }
            if let Some(vh) = pl.vpag_h {
                vm.put_prop(id, "vpag_h", Value::Integer(vh));
            }
        }
    }
    Ok(dict)
}

pub fn layer_load_province_image(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let data = read_image_storage(vm, &name)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    let pimg = crate::media::image::decode_image_province(&data)
        .map_err(|e| TjsThrow::error(e.to_string()))?;
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let image_w = st.image_width;
    let image_h = st.image_height;
    match build_province(&pimg, image_w, image_h) {
        Ok((prov, pw, ph)) => {
            st.province = prov;
            st.province_w = pw;
            st.province_h = ph;
            st.has_province = true;
            st.touch_image();
        }
        Err(e) => {
            st.has_province = false;
            st.province.clear();
            st.province_w = 0;
            st.province_h = 0;
            return Err(TjsThrow::error(e));
        }
    }
    Ok(Value::Void)
}

pub fn layer_save_layer_image(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let mut typ = "bmp".to_string();
    if args.len() >= 2 && !args[1].is_void() {
        typ = arg_str(args, 1).to_lowercase();
    }
    let (px, w, h) = {
        let st = vm.native_state::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        (st.pixels.clone(), st.image_width as u32, st.image_height as u32)
    };
    let data = encode_image(&px, w, h, &typ)?;
    let _hd = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    crate::main::plugin::storage_write_vm(vm, &name, &data).map_err(TjsThrow::error)?;
    Ok(Value::Void)
}

fn encode_image(px: &[u8], w: u32, h: u32, typ: &str) -> Result<Vec<u8>, TjsThrow> {
    let rgba = image::RgbaImage::from_raw(w, h, px.to_vec())
        .ok_or_else(|| TjsThrow::error("invalid image buffer"))?;
    if typ.starts_with("png") {
        let mut out = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(enc, &rgba, w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
        return Ok(out);
    }
    if typ.starts_with("jpg") || typ.starts_with("jpeg") {
        let mut out = Vec::new();
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        enc.encode_image(&rgb).map_err(|e| TjsThrow::error(e.to_string()))?;
        return Ok(out);
    }
    // BMP
    let depth: u32 = typ.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(32);
    let bpp = if depth <= 24 { 24u16 } else { 32u16 };
    let bytes_pp = (bpp / 8) as usize;
    let row_stride = (w as usize * bytes_pp + 3) & !3;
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
    let _ = rgba;
    Ok(out)
}

pub fn layer_get_main_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<LayerState>(this)?;
    let iw = st.image_width;
    let ih = st.image_height;
    if iw <= 0 || ih <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if x < 0 || y < 0 || x >= iw || y >= ih {
        return Ok(Value::Integer(0));
    }
    let i = ((y * iw + x) * 4) as usize;
    if i + 4 > st.pixels.len() {
        return Ok(Value::Integer(0));
    }
    let v = ((st.pixels[i] as i64) << 16)
        | ((st.pixels[i + 1] as i64) << 8)
        | st.pixels[i + 2] as i64;
    Ok(Value::Integer(v))
}

pub fn layer_set_main_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let color = arg_i64(args, 2) as u32;
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    if x < cx0 || y < cy0 || x >= cx1 || y >= cy1 {
        return Ok(Value::Void);
    }
    let iw = st.image_width;
    let i = ((y * iw + x) * 4) as usize;
    if i + 4 <= st.pixels.len() {
        let rgb = image_ops::actual_color(color & 0xffffff);
        st.pixels[i] = ((rgb >> 16) & 0xff) as u8;
        st.pixels[i + 1] = ((rgb >> 8) & 0xff) as u8;
        st.pixels[i + 2] = (rgb & 0xff) as u8;
    }
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_get_mask_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    if x < 0 || y < 0 || x >= st.image_width || y >= st.image_height {
        return Ok(Value::Integer(0));
    }
    let i = ((y * st.image_width + x) * 4 + 3) as usize;
    Ok(Value::Integer(st.pixels.get(i).copied().unwrap_or(0) as i64))
}

pub fn layer_set_mask_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let v = arg_i64(args, 2).clamp(0, 255) as u8;
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    if x < cx0 || y < cy0 || x >= cx1 || y >= cy1 {
        return Ok(Value::Void);
    }
    let iw = st.image_width;
    let i = ((y * iw + x) * 4 + 3) as usize;
    if i < st.pixels.len() {
        st.pixels[i] = v;
    }
    st.touch_image();
    Ok(Value::Void)
}

fn ensure_province(st: &mut LayerState) {
    let w = st.image_width.max(0);
    let h = st.image_height.max(0);
    if st.province_w != w || st.province_h != h || st.province.len() != (w * h) as usize {
        let mut pv = vec![0u8; (w * h) as usize];
        let pcw = w.min(st.province_w.max(0));
        let pch = h.min(st.province_h.max(0));
        if pcw > 0 && pch > 0 && !st.province.is_empty() {
            for y in 0..pch {
                for x in 0..pcw {
                    let si = (y * st.province_w + x) as usize;
                    let di = (y * w + x) as usize;
                    if si < st.province.len() && di < pv.len() {
                        pv[di] = st.province[si];
                    }
                }
            }
        }
        st.province = pv;
        st.province_w = w;
        st.province_h = h;
    }
    st.has_province = true;
}

pub fn layer_get_province_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let st = vm.native_state::<LayerState>(this)?;
    if !st.has_province || x < 0 || y < 0 || x >= st.province_w || y >= st.province_h {
        return Ok(Value::Integer(0));
    }
    let idx = (y * st.province_w + x) as usize;
    Ok(Value::Integer(st.province.get(idx).copied().unwrap_or(0) as i64))
}

pub fn layer_set_province_pixel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let v = arg_i64(args, 2) as i32;
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    ensure_province(&mut st);
    let (cx0, cy0, cx1, cy1) = st.clip_bounds();
    if x < cx0 || y < cy0 || x >= cx1 || y >= cy1 {
        return Ok(Value::Void);
    }
    if x >= 0 && y >= 0 && x < st.province_w && y < st.province_h {
        let idx = (y * st.province_w + x) as usize;
        if idx < st.province.len() {
            st.province[idx] = (v & 0xff) as u8;
        }
    }
    st.touch_image();
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub fn layer_fill_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_fill_rect", vm, this, args);
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let w = arg_i64(args, 2);
    let h = arg_i64(args, 3);
    let color = arg_i64(args, 4) as u32;
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width;
    let ih = st.image_height;
    let clip = Some(st.clip_bounds());
    let face = draw_face_of(&st);
    match face {
        crate::render::layer_blend::DF_PROVINCE => {
            ensure_province(&mut st);
            let val = (color & 0xff) as u8;
            let cb = st.clip_bounds();
            let x0 = x.max(cb.0);
            let y0 = y.max(cb.1);
            let x1 = (x + w).min(cb.2);
            let y1 = (y + h).min(cb.3);
            if x0 < x1 && y0 < y1 {
                if val == 0 && x0 == 0 && y0 == 0 && x1 == st.province_w && y1 == st.province_h {
                    st.province.clear();
                    st.province_w = 0;
                    st.province_h = 0;
                    st.has_province = false;
                } else {
                    let pw = st.province_w;
                    for py in y0..y1 {
                        for px in x0..x1 {
                            let i = (py * pw + px) as usize;
                            if i < st.province.len() {
                                st.province[i] = val;
                            }
                        }
                    }
                }
            }
        }
        crate::render::layer_blend::DF_MASK => {
            crate::render::layer_blend::fill_mask(
                &mut st.pixels,
                iw,
                ih,
                clip,
                x,
                y,
                w,
                h,
                (color & 0xff) as u8,
            );
        }
        crate::render::layer_blend::DF_OPAQUE if st.hold_alpha => {
            // dfOpaque + HoldAlpha: only RGB, keep destination alpha.
            let rgb = image_ops::actual_color(color & 0xffffff) & 0xffffff;
            let [r, g, b] = image_ops::rgb_bytes(rgb);
            let (cx0, cy0, cx1, cy1) = clip.unwrap_or((0, 0, iw, ih));
            let x0 = x.max(cx0);
            let y0 = y.max(cy0);
            let x1 = (x + w).min(cx1);
            let y1 = (y + h).min(cy1);
            if x0 < x1 && y0 < y1 {
                for py in y0..y1 {
                    for px in x0..x1 {
                        let i = ((py * iw + px) * 4) as usize;
                        if i + 4 <= st.pixels.len() {
                            st.pixels[i] = r;
                            st.pixels[i + 1] = g;
                            st.pixels[i + 2] = b;
                        }
                    }
                }
            }
        }
        _ => {
            // dfAlpha / dfAddAlpha / (dfOpaque without HoldAlpha): raw Fill.
            let rgb = image_ops::actual_color(color & 0xffffff) & 0xffffff;
            let argb = (color & 0xff000000) | rgb;
            crate::render::layer_blend::fill_raw(&mut st.pixels, iw, ih, clip, x, y, w, h, argb);
        }
    }
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_color_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 5 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let w = arg_i64(args, 2);
    let h = arg_i64(args, 3);
    let color = arg_i64(args, 4) as u32;
    let opa = arg_num(args, 5, 255);
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let iw = st.image_width;
    let ih = st.image_height;
    let clip = Some(st.clip_bounds());
    let face = draw_face_of(&st);
    let rgb = image_ops::actual_color(color & 0xffffff) & 0xffffff;
    match face {
        crate::render::layer_blend::DF_PROVINCE => {
            ensure_province(&mut st);
            let val = (color & 0xff) as u8;
            let (cx0, cy0, cx1, cy1) = clip.unwrap_or((0, 0, iw, ih));
            let x0 = x.max(cx0);
            let y0 = y.max(cy0);
            let x1 = (x + w).min(cx1);
            let y1 = (y + h).min(cy1);
            if x0 < x1 && y0 < y1 {
                if val == 0 && x0 == 0 && y0 == 0 && x1 == st.province_w && y1 == st.province_h {
                    st.province.clear();
                    st.province_w = 0;
                    st.province_h = 0;
                    st.has_province = false;
                } else {
                    let pw = st.province_w;
                    for py in y0..y1 {
                        for px in x0..x1 {
                            let i = (py * pw + px) as usize;
                            if i < st.province.len() {
                                st.province[i] = val;
                            }
                        }
                    }
                }
            }
        }
        crate::render::layer_blend::DF_MASK => {
            crate::render::layer_blend::fill_mask(
                &mut st.pixels,
                iw,
                ih,
                clip,
                x,
                y,
                w,
                h,
                (color & 0xff) as u8,
            );
        }
        crate::render::layer_blend::DF_ADDALPHA => {
            if opa < 0 {
                return Err(TjsThrow::error(
                    "negative opacity is not supported on this face",
                ));
            }
            crate::render::layer_blend::fill_color_on_add_alpha(
                &mut st.pixels,
                iw,
                ih,
                clip,
                x,
                y,
                w,
                h,
                rgb,
                opa,
            );
        }
        crate::render::layer_blend::DF_OPAQUE => {
            // Reference `iTVPBaseBitmap::FillColor` only fills on the opaque
            // face when opacity is 255; for 0 < opa < 255 its software branch
            // hits ConstColorAlphaBlend without setting the opacity parameter
            // (which stays 0), so the call is effectively a no-op.
            if opa >= 255 {
                crate::render::layer_blend::fill_color(
                    &mut st.pixels, iw, ih, clip, x, y, w, h, rgb, 255,
                );
            }
        }
        _ => {
            // dfAlpha / dfBoth
            if opa > 0 {
                crate::render::layer_blend::fill_color_on_alpha(
                    &mut st.pixels,
                    iw,
                    ih,
                    clip,
                    x,
                    y,
                    w,
                    h,
                    rgb,
                    opa,
                );
            } else {
                crate::render::layer_blend::remove_const_opacity_rect(
                    &mut st.pixels,
                    iw,
                    ih,
                    clip,
                    x,
                    y,
                    w,
                    h,
                    -opa,
                );
            }
        }
    }
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

fn draw_text_common(
    vm: &mut Vm,
    this: ObjId,
    x: i64,
    y: i64,
    text: &str,
    color: u32,
    opacity: i64,
    aa: bool,
    shadow_level: i64,
    shadow_color: u32,
    shadow_width: i64,
    shadow_ofs_x: i64,
    shadow_ofs_y: i64,
) -> Result<(), TjsThrow> {
    let font_obj = vm.native_state::<LayerState>(this)?.font_obj;
    let fstate = layer_font_state(vm, font_obj);
    let host = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    {
        let mut hb = host.borrow_mut();
        crate::classes::font::ensure_face_loaded(&mut hb, &fstate.face);
    }
    let hb = host.borrow();
    let Some(lf) = pick_font(&hb, &fstate.face) else {
        return Ok(());
    };
    let prerender = crate::classes::font::prerender_for(&hb, &fstate);
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    let face = draw_face_of(&st);
    if !face_drawable(face) {
        return Err(TjsThrow::error("not drawable face type"));
    }
    if face == crate::render::layer_blend::DF_ADDALPHA && opacity < 0 {
        return Err(TjsThrow::error(
            "negative opacity is not supported on this face",
        ));
    }
    let opa = if face == crate::render::layer_blend::DF_ALPHA {
        opacity.clamp(-255, 255)
    } else {
        opacity.clamp(0, 255)
    };
    if opa == 0 {
        return Ok(());
    }
    let iw = st.image_width;
    let ih = st.image_height;
    let clip = st.clip_bounds();
    let mut ts = TextStyle::simple(&lf.font, fstate.pixel_size(), color, 255);
    ts.fallback = crate::classes::font::default_font(&hb).map(|f| &f.font);
    ts.color = image_ops::actual_color(color & 0xffffff);
    ts.opacity = opa;
    ts.antialias = aa;
    ts.bold = fstate.bold;
    ts.italic = fstate.italic;
    ts.vertical = false;
    ts.angle = fstate.angle;
    ts.strikeout = fstate.strikeout;
    ts.underline = fstate.underline;
    ts.dest_face = face;
    ts.shadow_level = shadow_level;
    ts.shadow_color = shadow_color & 0x00ffffff;
    ts.shadow_width = shadow_width;
    ts.shadow_ofs_x = shadow_ofs_x;
    ts.shadow_ofs_y = shadow_ofs_y;
    render::draw_text_ex(
        &mut st.pixels,
        iw.max(0) as usize,
        ih.max(0) as usize,
        Some(clip),
        x,
        y,
        text,
        &ts,
        prerender.as_deref(),
    );
    st.touch_image();
    drop(hb);
    mark_render(vm);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn layer_draw_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let text = arg_str(args, 2);
    let color = arg_i64(args, 3) as u32;
    let opacity = arg_num(args, 4, 255);
    let aa = arg_bool(args, 5, true);
    let shadow_level = arg_num(args, 6, 0);
    let shadow_color = arg_num(args, 7, 0) as u32;
    let shadow_width = arg_num(args, 8, 0);
    let shadow_ofs_x = arg_num(args, 9, 0);
    let shadow_ofs_y = arg_num(args, 10, 0);
    draw_text_common(
        vm, this, x, y, &text, color, opacity, aa, shadow_level, shadow_color, shadow_width,
        shadow_ofs_x, shadow_ofs_y,
    )?;
    Ok(Value::Void)
}

pub fn layer_draw_glyph(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let glyph = arg(args, 2);
    let color = arg_i64(args, 3) as u32;
    let opacity = arg_num(args, 4, 255);
    let aa = arg_bool(args, 5, true);
    let shadow_level = arg_num(args, 6, 0);
    let shadow_color = arg_num(args, 7, 0) as u32;
    let shadow_width = arg_num(args, 8, 0);
    let shadow_ofs_x = arg_num(args, 9, 0);
    let shadow_ofs_y = arg_num(args, 10, 0);
    // A glyph object is a dictionary produced by Font.getGlyphDrawRect; when a
    // bitmap/text is passed instead, fall back to text.
    let text = if let Value::Object(gid) = glyph {
        let t = vm.get_property(gid, "text").unwrap_or(Value::Void);
        if !t.is_void() {
            tjs2::ops::to_string(&t)
        } else {
            let g = vm.get_property(gid, "glyph").unwrap_or(Value::Void);
            if g.is_void() { String::new() } else { tjs2::ops::to_string(&g) }
        }
    } else {
        tjs2::ops::to_string(&glyph)
    };
    draw_text_common(
        vm, this, x, y, &text, color, opacity, aa, shadow_level, shadow_color, shadow_width,
        shadow_ofs_x, shadow_ofs_y,
    )?;
    Ok(Value::Void)
}

fn layer_province_of(vm: &Vm, id: ObjId) -> Option<(Vec<u8>, i64, i64)> {
    let st = vm.native_state::<LayerState>(id).ok()?;
    if st.has_province && !st.province.is_empty() {
        Some((st.province.clone(), st.province_w, st.province_h))
    } else {
        None
    }
}

pub fn src_image(vm: &Vm, v: &Value) -> Option<(Vec<u8>, i64, i64, i64)> {
    let id = v.as_object()?;
    if let Ok(st) = vm.native_state::<LayerState>(id) {
        if st.image_width <= 0 || st.image_height <= 0 {
            return None;
        }
        return Some((
            st.pixels.clone(),
            st.image_width,
            st.image_height,
            st.layer_type,
        ));
    }
    if let Ok(b) = vm.native_state::<crate::classes::bitmap::BitmapState>(id) {
        return Some((b.pixels.clone(), b.width, b.height, 2));
    }
    None
}

const SRC_OWNER_LAYER: u8 = 0;
const SRC_OWNER_BITMAP: u8 = 1;

/// Borrowed-out source pixels for a blit. Pixels are temporarily moved out of
/// the source layer/bitmap so the destination (a different object) can be
/// borrowed mutably without cloning the whole source image. [restore] must be
/// called before returning to the script.
pub(super) struct SrcImage {
    pixels: Vec<u8>,
    w: i64,
    h: i64,
    layer_type: i64,
    owner: Option<(u8, ObjId)>,
}

impl SrcImage {
    fn restore(mut self, vm: &mut Vm) {
        if let Some((kind, id)) = self.owner.take() {
            let px = std::mem::take(&mut self.pixels);
            if kind == SRC_OWNER_LAYER {
                if let Ok(st) = vm.native_state_mut::<LayerState>(id) {
                    st.pixels = px;
                }
            } else if let Ok(b) = vm.native_state_mut::<crate::classes::bitmap::BitmapState>(id) {
                b.pixels = px;
            }
        }
    }

    fn automode(&self) -> i64 {
        crate::render::layer_blend::operation_mode_from_type(self.layer_type)
    }
}

fn clone_src_image(vm: &Vm, v: &Value) -> Option<SrcImage> {
    let id = v.as_object()?;
    if let Ok(st) = vm.native_state::<LayerState>(id) {
        if st.image_width <= 0 || st.image_height <= 0 {
            return None;
        }
        return Some(SrcImage {
            pixels: st.pixels.clone(),
            w: st.image_width,
            h: st.image_height,
            layer_type: st.layer_type,
            owner: None,
        });
    }
    if let Ok(b) = vm.native_state::<crate::classes::bitmap::BitmapState>(id) {
        return Some(SrcImage {
            pixels: b.pixels.clone(),
            w: b.width,
            h: b.height,
            layer_type: 2,
            owner: None,
        });
    }
    None
}

fn take_src_image_ex(vm: &mut Vm, v: &Value, dest: Option<ObjId>) -> Option<SrcImage> {
    let id = v.as_object()?;
    if Some(id) == dest {
        return clone_src_image(vm, v);
    }
    if vm.native_state::<LayerState>(id).is_ok() {
        let st = vm.native_state_mut::<LayerState>(id).ok()?;
        if st.image_width <= 0 || st.image_height <= 0 || st.pixels.is_empty() {
            return None;
        }
        let (w, h, layer_type) = (st.image_width, st.image_height, st.layer_type);
        let pixels = std::mem::take(&mut st.pixels);
        return Some(SrcImage {
            pixels,
            w,
            h,
            layer_type,
            owner: Some((SRC_OWNER_LAYER, id)),
        });
    }
    if vm
        .native_state::<crate::classes::bitmap::BitmapState>(id)
        .is_ok()
    {
        let b = vm
            .native_state_mut::<crate::classes::bitmap::BitmapState>(id)
            .ok()?;
        let (w, h) = (b.width, b.height);
        let pixels = std::mem::take(&mut b.pixels);
        return Some(SrcImage {
            pixels,
            w,
            h,
            layer_type: 2,
            owner: Some((SRC_OWNER_BITMAP, id)),
        });
    }
    None
}

fn with_src_image<R>(
    vm: &mut Vm,
    v: &Value,
    dest: Option<ObjId>,
    f: impl FnOnce(&mut Vm, &SrcImage) -> Result<R, TjsThrow>,
) -> Option<Result<R, TjsThrow>> {
    let src = take_src_image_ex(vm, v, dest)?;
    let r = f(vm, &src);
    src.restore(vm);
    Some(r)
}

fn take_src_layer(vm: &mut Vm, id: ObjId, dest: Option<ObjId>) -> Result<SrcImage, TjsThrow> {
    let v = Value::Object(id);
    let Some(src) = take_src_image_ex(vm, &v, dest) else {
        return Err(TjsThrow::error("source layer has no image"));
    };
    if src.pixels.is_empty() {
        src.restore(vm);
        return Err(TjsThrow::error("source layer has no image"));
    }
    Ok(src)
}

fn with_src_layer<R>(
    vm: &mut Vm,
    id: ObjId,
    dest: Option<ObjId>,
    f: impl FnOnce(&mut Vm, &SrcImage) -> Result<R, TjsThrow>,
) -> Result<R, TjsThrow> {
    let src = take_src_layer(vm, id, dest)?;
    let r = f(vm, &src);
    src.restore(vm);
    r
}

fn layer_has_image(vm: &Vm, id: ObjId) -> Result<(), TjsThrow> {
    let s = vm.native_state::<LayerState>(id)?;
    if s.image_width <= 0 || s.image_height <= 0 || s.pixels.is_empty() {
        return Err(TjsThrow::error("source layer has no image"));
    }
    Ok(())
}

fn src_automode(vm: &Vm, v: &Value) -> Option<i64> {
    let id = v.as_object()?;
    if let Ok(st) = vm.native_state::<LayerState>(id) {
        if st.image_width <= 0 || st.image_height <= 0 {
            return None;
        }
        return Some(crate::render::layer_blend::operation_mode_from_type(st.layer_type));
    }
    if vm.native_state::<crate::classes::bitmap::BitmapState>(id).is_ok() {
        return Some(crate::render::layer_blend::OM_ALPHA);
    }
    None
}

fn dest_image_info(st: &LayerState) -> (i64, i64, Option<Clip>) {
    (st.image_width, st.image_height, Some(st.clip_bounds()))
}

fn require_layer_obj(vm: &Vm, v: &Value) -> Result<ObjId, TjsThrow> {
    let id = v
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a layer"))?;
    if vm.native_state::<LayerState>(id).is_err() {
        return Err(TjsThrow::error("please specify a layer"));
    }
    Ok(id)
}

pub fn layer_piled_copy(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_piled_copy", vm, this, args);
    if args.len() < 7 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dx = arg_i64(args, 0);
    let dy = arg_i64(args, 1);
    let srcv = arg(args, 2);
    let sx = arg_i64(args, 3);
    let sy = arg_i64(args, 4);
    let sw = arg_i64(args, 5);
    let sh = arg_i64(args, 6);
    let src_id = require_layer_obj(vm, &srcv)?;
    layer_has_image(vm, src_id)?;
    if vm.native_state::<LayerState>(this)?.image_width <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    // PiledCopy transfers the piled (composited) image of the source layer.
    let Some((composited, cw, ch)) = crate::classes::layer_core::render_layer_image(vm, src_id) else {
        return Err(TjsThrow::error("source layer has no image"));
    };
    let st = vm.native_state_mut::<LayerState>(this)?;
    let (iw, ih, clip) = dest_image_info(&st);
    if iw <= 0 || ih <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::copy_rect_raw(
        &mut st.pixels,
        iw,
        ih,
        clip,
        dx,
        dy,
        &composited,
        cw,
        ch,
        sx,
        sy,
        sw,
        sh,
    );
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_copy_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_copy_rect", vm, this, args);
    if args.len() < 7 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dx = arg_i64(args, 0);
    let dy = arg_i64(args, 1);
    let srcv = arg(args, 2);
    let sx = arg_i64(args, 3);
    let sy = arg_i64(args, 4);
    let sw = arg_i64(args, 5);
    let sh = arg_i64(args, 6);
    let src_id = srcv.as_object();
    let dest_face = draw_face_of(vm.native_state::<LayerState>(this)?);
    if dest_face == crate::render::layer_blend::DF_PROVINCE {
        let prov = src_id.and_then(|id| layer_province_of(vm, id));
        let fallback_lum = if prov.is_none() {
            match src_image(vm, &srcv) {
                Some((spix, siw, sih, _)) => {
                    let mut lum = vec![0u8; (siw * sih) as usize];
                    for i in 0..(siw * sih) as usize {
                        if (i + 1) * 4 <= spix.len() {
                            let r = spix[i * 4] as u32;
                            let g = spix[i * 4 + 1] as u32;
                            let b = spix[i * 4 + 2] as u32;
                            lum[i] = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
                        }
                    }
                    Some((lum, siw, sih))
                }
                None => None,
            }
        } else {
            None
        };
        let mut st = vm.native_state_mut::<LayerState>(this)?;
        ensure_province(&mut st);
        let (pw, ph) = (st.province_w.max(0), st.province_h.max(0));
        let clip = st.clip_bounds();
        let (cx0, cy0, cx1, cy1) = clip;
        let (sp, siw, sih) = match prov.or(fallback_lum) {
            Some((p, w, h)) => (p, w, h),
            None => return Err(TjsThrow::error("specify a layer or bitmap")),
        };
        for y in 0..sh.max(0) {
            let ty = dy + y;
            if ty < cy0 || ty >= cy1 || ty < 0 || ty >= ph {
                continue;
            }
            let syy = sy + y;
            for x in 0..sw.max(0) {
                let tx = dx + x;
                if tx < cx0 || tx >= cx1 || tx < 0 || tx >= pw {
                    continue;
                }
                let sxx = sx + x;
                let val = if sxx >= 0 && syy >= 0 && sxx < siw && syy < sih {
                    sp.get((syy * siw + sxx) as usize).copied().unwrap_or(0)
                } else {
                    0
                };
                let di = (ty * pw + tx) as usize;
                if di < st.province.len() {
                    st.province[di] = val;
                }
            }
        }
        st.touch_image();
        mark_render(vm);
        return Ok(Value::Void);
    }
    with_src_image(vm, &srcv, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        let (iw, ih, clip) = dest_image_info(&st);
        if iw <= 0 || ih <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        if dest_face == crate::render::layer_blend::DF_MASK {
            let (cx0, cy0, cx1, cy1) = clip.unwrap_or((0, 0, iw, ih));
            for y in 0..sh.max(0) {
                let ty = dy + y;
                if ty < cy0 || ty >= cy1 || ty < 0 || ty >= ih {
                    continue;
                }
                let syy = sy + y;
                for x in 0..sw.max(0) {
                    let tx = dx + x;
                    if tx < cx0 || tx >= cx1 || tx < 0 || tx >= iw {
                        continue;
                    }
                    let sxx = sx + x;
                    if sxx >= 0 && syy >= 0 && sxx < siw && syy < sih {
                        let si = ((syy * siw + sxx) * 4 + 3) as usize;
                        let a = spix.get(si).copied().unwrap_or(0);
                        let di = ((ty * iw + tx) * 4 + 3) as usize;
                        if di < st.pixels.len() {
                            st.pixels[di] = a;
                        }
                    }
                }
            }
        } else if dest_face == crate::render::layer_blend::DF_OPAQUE && st.hold_alpha {
            // CopyRect with TVP_BB_COPY_MAIN only: RGB copied, alpha preserved.
            let (cx0, cy0, cx1, cy1) = clip.unwrap_or((0, 0, iw, ih));
            for y in 0..sh.max(0) {
                let ty = dy + y;
                if ty < cy0 || ty >= cy1 || ty < 0 || ty >= ih {
                    continue;
                }
                let syy = sy + y;
                if syy < 0 || syy >= sih {
                    continue;
                }
                for x in 0..sw.max(0) {
                    let tx = dx + x;
                    if tx < cx0 || tx >= cx1 || tx < 0 || tx >= iw {
                        continue;
                    }
                    let sxx = sx + x;
                    if sxx < 0 || sxx >= siw {
                        continue;
                    }
                    let si = ((syy * siw + sxx) * 4) as usize;
                    let di = ((ty * iw + tx) * 4) as usize;
                    if si + 4 <= spix.len() && di + 4 <= st.pixels.len() {
                        st.pixels[di] = spix[si];
                        st.pixels[di + 1] = spix[si + 1];
                        st.pixels[di + 2] = spix[si + 2];
                    }
                }
            }
        } else {
            image_ops::copy_rect_raw(
                &mut st.pixels, iw, ih, clip, dx, dy, spix, siw, sih, sx, sy, sw, sh,
            );
        }
        st.touch_image();
        mark_render(vm);
        Ok(Value::Void)
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

pub fn layer_pile_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_pile_rect", vm, this, args);
    if args.len() < 7 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dx = arg_i64(args, 0);
    let dy = arg_i64(args, 1);
    let srcv = arg(args, 2);
    let sx = arg_i64(args, 3);
    let sy = arg_i64(args, 4);
    let sw = arg_i64(args, 5);
    let sh = arg_i64(args, 6);
    let opa = arg_num(args, 7, 255);
    let src_id = require_layer_obj(vm, &srcv)?;
    with_src_layer(vm, src_id, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        let face = draw_face_of(&st);
        if face != crate::render::layer_blend::DF_ALPHA && face != crate::render::layer_blend::DF_OPAQUE {
            return Err(TjsThrow::error("not drawable face type"));
        }
        let (iw, ih, clip) = dest_image_info(&st);
        if iw <= 0 || ih <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let method = if face == crate::render::layer_blend::DF_ALPHA {
            crate::render::layer_blend::BltMethod::AlphaOnAlpha
        } else {
            crate::render::layer_blend::BltMethod::Alpha
        };
        let hold_alpha = st.hold_alpha;
        crate::render::layer_blend::blt_rect(
            &mut st.pixels,
            iw as usize,
            ih as usize,
            clip,
            dx,
            dy,
            spix,
            siw as usize,
            sih as usize,
            sx,
            sy,
            sw,
            sh,
            method,
            opa.clamp(0, 255) as u32,
            hold_alpha,
        );
        st.touch_image();
        mark_render(vm);
        Ok(Value::Void)
    })
}

pub fn layer_blend_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_blend_rect", vm, this, args);
    if args.len() < 7 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dx = arg_i64(args, 0);
    let dy = arg_i64(args, 1);
    let srcv = arg(args, 2);
    let sx = arg_i64(args, 3);
    let sy = arg_i64(args, 4);
    let sw = arg_i64(args, 5);
    let sh = arg_i64(args, 6);
    let opa = arg_num(args, 7, 255);
    let src_id = require_layer_obj(vm, &srcv)?;
    with_src_layer(vm, src_id, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        let face = draw_face_of(&st);
        if face != crate::render::layer_blend::DF_ALPHA && face != crate::render::layer_blend::DF_OPAQUE {
            return Err(TjsThrow::error("not drawable face type"));
        }
        let (iw, ih, clip) = dest_image_info(&st);
        if iw <= 0 || ih <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let method = if face == crate::render::layer_blend::DF_ALPHA {
            crate::render::layer_blend::BltMethod::CopyOnAlpha
        } else {
            crate::render::layer_blend::BltMethod::Copy
        };
        let hold_alpha = st.hold_alpha;
        crate::render::layer_blend::blt_rect(
            &mut st.pixels,
            iw as usize,
            ih as usize,
            clip,
            dx,
            dy,
            spix,
            siw as usize,
            sih as usize,
            sx,
            sy,
            sw,
            sh,
            method,
            opa.clamp(0, 255) as u32,
            hold_alpha,
        );
        st.touch_image();
        mark_render(vm);
        Ok(Value::Void)
    })
}

pub fn layer_operate_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_operate_rect", vm, this, args);
    if args.len() < 7 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dx = arg_i64(args, 0);
    let dy = arg_i64(args, 1);
    let srcv = arg(args, 2);
    let sx = arg_i64(args, 3);
    let sy = arg_i64(args, 4);
    let sw = arg_i64(args, 5);
    let sh = arg_i64(args, 6);
    let mut mode = arg_num(args, 7, crate::render::layer_blend::OM_AUTO);
    let opa = arg_num(args, 8, 255);
    with_src_image(vm, &srcv, Some(this), |vm, src| {
        if mode == crate::render::layer_blend::OM_AUTO {
            mode = src.automode();
        }
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let face = draw_face_of(&st);
        let Some(method) = crate::render::layer_blend::method_from_operation_mode(mode, face) else {
            return Err(TjsThrow::error("not drawable face type"));
        };
        let (iw, ih, clip) = dest_image_info(&st);
        let hold_alpha = st.hold_alpha;
        crate::render::layer_blend::blt_rect(
            &mut st.pixels,
            iw as usize,
            ih as usize,
            clip,
            dx,
            dy,
            spix,
            siw as usize,
            sih as usize,
            sx,
            sy,
            sw,
            sh,
            method,
            opa.clamp(0, 255) as u32,
            hold_alpha,
        );
        st.touch_image();
        mark_render(vm);
        Ok(Value::Void)
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

pub fn layer_copy9patch(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let srcv = arg(args, 0);
    with_src_image(vm, &srcv, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let (iw, ih) = (st.image_width, st.image_height);
        match image_ops::copy9patch(&mut st.pixels, iw, ih, spix, siw, sih) {
            Some((l, t, r, b)) => {
                st.touch_image();
                mark_render(vm);
                let rect = crate::classes::bitmap::new_rect_value(vm, l, t, r, b);
                Ok(rect)
            }
            None => Ok(Value::Void),
        }
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

fn stretch_copy_common(
    vm: &mut Vm,
    this: ObjId,
    dest: (i64, i64, i64, i64),
    srcv: &Value,
    srect: (i64, i64, i64, i64),
    opa: i64,
    stype: i64,
) -> Result<(), TjsThrow> {
    with_src_image(vm, srcv, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let face = draw_face_of(&st);
        if !face_drawable(face) {
            return Err(TjsThrow::error("not drawable face type"));
        }
        let (iw, ih, clip) = dest_image_info(&st);
        let hda = face == crate::render::layer_blend::DF_OPAQUE && st.hold_alpha;
        image_ops::stretch_rect(
            &mut st.pixels,
            iw,
            ih,
            clip,
            dest,
            spix,
            siw,
            sih,
            srect,
            crate::render::layer_blend::BltMethod::Copy,
            opa,
            stype,
            hda,
        );
        st.touch_image();
        mark_render(vm);
        Ok(())
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

pub fn layer_stretch_copy(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_stretch_copy", vm, this, args);
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dest = (
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    );
    let srcv = arg(args, 4);
    let srect = (
        arg_i64(args, 5),
        arg_i64(args, 6),
        arg_i64(args, 7),
        arg_i64(args, 8),
    );
    let stype = arg_num(args, 9, 0);
    let _typeopt = arg_real(args, 10, if stype == 3 || stype == 5 { -1.0 } else { 0.0 });
    stretch_copy_common(vm, this, dest, &srcv, srect, 255, stype)?;
    Ok(Value::Void)
}

fn stretch_pile_blend(
    vm: &mut Vm,
    this: ObjId,
    dest: (i64, i64, i64, i64),
    srcv: &Value,
    srect: (i64, i64, i64, i64),
    opa: i64,
    stype: i64,
    blend: bool,
) -> Result<(), TjsThrow> {
    let src_id = require_layer_obj(vm, srcv)?;
    with_src_layer(vm, src_id, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let face = draw_face_of(&st);
        if face != crate::render::layer_blend::DF_ALPHA && face != crate::render::layer_blend::DF_OPAQUE {
            return Err(TjsThrow::error("not drawable face type"));
        }
        let (iw, ih, clip) = dest_image_info(&st);
        let hold_alpha = st.hold_alpha;
        let method = match (face, blend) {
            (crate::render::layer_blend::DF_ALPHA, false) => crate::render::layer_blend::BltMethod::AlphaOnAlpha,
            (crate::render::layer_blend::DF_ALPHA, true) => crate::render::layer_blend::BltMethod::CopyOnAlpha,
            (_, false) => crate::render::layer_blend::BltMethod::Alpha,
            (_, true) => crate::render::layer_blend::BltMethod::Copy,
        };
        image_ops::stretch_rect(
            &mut st.pixels,
            iw,
            ih,
            clip,
            dest,
            spix,
            siw,
            sih,
            srect,
            method,
            opa,
            stype,
            hold_alpha,
        );
        st.touch_image();
        mark_render(vm);
        Ok(())
    })
}

pub fn layer_stretch_pile(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_stretch_pile", vm, this, args);
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dest = (
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    );
    let srcv = arg(args, 4);
    let srect = (
        arg_i64(args, 5),
        arg_i64(args, 6),
        arg_i64(args, 7),
        arg_i64(args, 8),
    );
    let opa = arg_num(args, 9, 255);
    let stype = arg_num(args, 10, 0);
    stretch_pile_blend(vm, this, dest, &srcv, srect, opa, stype, false)?;
    Ok(Value::Void)
}

pub fn layer_stretch_blend(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_stretch_blend", vm, this, args);
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dest = (
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    );
    let srcv = arg(args, 4);
    let srect = (
        arg_i64(args, 5),
        arg_i64(args, 6),
        arg_i64(args, 7),
        arg_i64(args, 8),
    );
    let opa = arg_num(args, 9, 255);
    let stype = arg_num(args, 10, 0);
    stretch_pile_blend(vm, this, dest, &srcv, srect, opa, stype, true)?;
    Ok(Value::Void)
}

pub fn layer_operate_stretch(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_operate_stretch", vm, this, args);
    if args.len() < 9 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dest = (
        arg_i64(args, 0),
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
    );
    let srcv = arg(args, 4);
    let srect = (
        arg_i64(args, 5),
        arg_i64(args, 6),
        arg_i64(args, 7),
        arg_i64(args, 8),
    );
    let mut mode = arg_num(args, 9, crate::render::layer_blend::OM_AUTO);
    let opa = arg_num(args, 10, 255);
    let stype = arg_num(args, 11, 0);
    let _ = arg_real(args, 12, if stype == 3 || stype == 5 { -1.0 } else { 0.0 });
    with_src_image(vm, &srcv, Some(this), |vm, src| {
        if mode == crate::render::layer_blend::OM_AUTO {
            mode = src.automode();
        }
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let face = draw_face_of(&st);
        let Some(method) = crate::render::layer_blend::method_from_operation_mode(mode, face) else {
            return Err(TjsThrow::error("not drawable face type"));
        };
        let (iw, ih, clip) = dest_image_info(&st);
        let hold_alpha = st.hold_alpha;
        image_ops::stretch_rect(
            &mut st.pixels,
            iw,
            ih,
            clip,
            dest,
            spix,
            siw,
            sih,
            srect,
            method,
            opa,
            stype,
            hold_alpha,
        );
        st.touch_image();
        mark_render(vm);
        Ok(Value::Void)
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

#[allow(clippy::too_many_arguments)]
fn affine_dispatch(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    method: crate::render::layer_blend::BltMethod,
    opa: i64,
    stype: i64,
    clear: bool,
    hda: bool,
) -> Result<(), TjsThrow> {
    let srcv = arg(args, 0);
    let srect = (
        arg_i64(args, 1),
        arg_i64(args, 2),
        arg_i64(args, 3),
        arg_i64(args, 4),
    );
    let affine_flag = arg_bool(args, 5, false);
    let a = arg_real(args, 6, 0.0);
    let b = arg_real(args, 7, 0.0);
    let c = arg_real(args, 8, 0.0);
    let d = arg_real(args, 9, 0.0);
    let e = arg_real(args, 10, 0.0);
    let f = arg_real(args, 11, 0.0);
    let mat = if affine_flag {
        [a, b, c, d, e, f]
    } else {
        render::matrix_from_points(srect, (a, b), (c, d), (e, f))
    };
    with_src_image(vm, &srcv, Some(this), |vm, src| {
        let spix = &src.pixels;
        let siw = src.w;
        let sih = src.h;
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        let (iw, ih, clip) = dest_image_info(&st);
        let bounds = clip.unwrap_or((0, 0, iw, ih));
        image_ops::affine_rect(
            &mut st.pixels,
            iw,
            ih,
            clip,
            bounds,
            spix,
            siw,
            sih,
            srect,
            mat,
            method,
            opa,
            stype,
            clear,
            hda,
        );
        st.touch_image();
        mark_render(vm);
        Ok(())
    })
    .unwrap_or_else(|| Err(TjsThrow::error("specify a layer or bitmap")))
}

pub fn layer_affine_copy(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_affine_copy", vm, this, args);
    if args.len() < 12 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let stype = arg_num(args, 12, 0);
    let clear = arg_bool(args, 13, false);
    let (face, hold_alpha) = {
        let st = vm.native_state::<LayerState>(this)?;
        (draw_face_of(&st), st.hold_alpha)
    };
    if !face_drawable(face) {
        return Err(TjsThrow::error("not drawable face type"));
    }
    let hda = face == crate::render::layer_blend::DF_OPAQUE && hold_alpha;
    affine_dispatch(
        vm,
        this,
        args,
        crate::render::layer_blend::BltMethod::Copy,
        255,
        stype,
        clear,
        hda,
    )?;
    Ok(Value::Void)
}

pub fn layer_affine_pile(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_affine_pile", vm, this, args);
    if args.len() < 12 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let src_id = require_layer_obj(vm, &arg(args, 0))?;
    layer_has_image(vm, src_id)?;
    let opa = arg_num(args, 12, 255);
    let stype = arg_num(args, 13, 0);
    let st = vm.native_state::<LayerState>(this)?;
    let face = draw_face_of(&st);
    let hold_alpha = st.hold_alpha;
    if face != crate::render::layer_blend::DF_ALPHA && face != crate::render::layer_blend::DF_OPAQUE {
        return Err(TjsThrow::error("not drawable face type"));
    }
    let method = if face == crate::render::layer_blend::DF_ALPHA {
        crate::render::layer_blend::BltMethod::AlphaOnAlpha
    } else {
        crate::render::layer_blend::BltMethod::Alpha
    };
    affine_dispatch(vm, this, args, method, opa, stype, false, hold_alpha)?;
    Ok(Value::Void)
}

pub fn layer_affine_blend(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_affine_blend", vm, this, args);
    if args.len() < 12 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let src_id = require_layer_obj(vm, &arg(args, 0))?;
    layer_has_image(vm, src_id)?;
    let opa = arg_num(args, 12, 255);
    let stype = arg_num(args, 13, 0);
    let st = vm.native_state::<LayerState>(this)?;
    let face = draw_face_of(&st);
    let hold_alpha = st.hold_alpha;
    if face != crate::render::layer_blend::DF_ALPHA && face != crate::render::layer_blend::DF_OPAQUE {
        return Err(TjsThrow::error("not drawable face type"));
    }
    let method = if face == crate::render::layer_blend::DF_ALPHA {
        crate::render::layer_blend::BltMethod::CopyOnAlpha
    } else {
        crate::render::layer_blend::BltMethod::Copy
    };
    affine_dispatch(vm, this, args, method, opa, stype, false, hold_alpha)?;
    Ok(Value::Void)
}

pub fn layer_operate_affine(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_operate_affine", vm, this, args);
    if args.len() < 12 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let srcv = arg(args, 0);
    let Some(automode) = src_automode(vm, &srcv) else {
        return Err(TjsThrow::error("specify a layer or bitmap"));
    };
    let mut mode = arg_num(args, 12, crate::render::layer_blend::OM_AUTO);
    if mode == crate::render::layer_blend::OM_AUTO {
        mode = automode;
    }
    let opa = arg_num(args, 13, 255);
    let stype = arg_num(args, 14, 0);
    let (face, hold_alpha) = {
        let st = vm.native_state::<LayerState>(this)?;
        (draw_face_of(&st), st.hold_alpha)
    };
    let Some(method) = crate::render::layer_blend::method_from_operation_mode(mode, face) else {
        return Err(TjsThrow::error("not drawable face type"));
    };
    affine_dispatch(vm, this, args, method, opa, stype, false, hold_alpha)?;
    Ok(Value::Void)
}

pub fn layer_do_box_blur(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let hx = arg_num(args, 0, 1).max(0);
    let hy = arg_num(args, 1, 1).max(0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    if iw == 0 || ih == 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::box_blur(&mut st.pixels, iw, ih, hx, hy);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_adjust_gamma(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    let mut r = (1.0, 0.0, 255.0);
    let mut g = (1.0, 0.0, 255.0);
    let mut b = (1.0, 0.0, 255.0);
    if !args[0].is_void() {
        r.0 = tjs2::ops::to_real(&args[0]);
    }
    if args.len() >= 2 && !args[1].is_void() {
        r.1 = tjs2::ops::to_real(&args[1]);
    }
    if args.len() >= 3 && !args[2].is_void() {
        r.2 = tjs2::ops::to_real(&args[2]);
    }
    if args.len() >= 4 && !args[3].is_void() {
        g.0 = tjs2::ops::to_real(&args[3]);
    }
    if args.len() >= 5 && !args[4].is_void() {
        g.1 = tjs2::ops::to_real(&args[4]);
    }
    if args.len() >= 6 && !args[5].is_void() {
        g.2 = tjs2::ops::to_real(&args[5]);
    }
    if args.len() >= 7 && !args[6].is_void() {
        b.0 = tjs2::ops::to_real(&args[6]);
    }
    if args.len() >= 8 && !args[7].is_void() {
        b.1 = tjs2::ops::to_real(&args[7]);
    }
    if args.len() >= 9 && !args[8].is_void() {
        b.2 = tjs2::ops::to_real(&args[8]);
    }
    let st = vm.native_state_mut::<LayerState>(this)?;
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    if iw == 0 || ih == 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::adjust_gamma(&mut st.pixels, iw, ih, r, g, b);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_do_gray_scale(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    if st.image_width <= 0 || st.image_height <= 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::grayscale(&mut st.pixels);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_flip_lr(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    if iw == 0 || ih == 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::flip_lr(&mut st.pixels, iw, ih);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_flip_ud(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    let iw = st.image_width.max(0) as usize;
    let ih = st.image_height.max(0) as usize;
    if iw == 0 || ih == 0 {
        return Err(TjsThrow::error("not drawable layer type"));
    }
    image_ops::flip_ud(&mut st.pixels, iw, ih);
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_convert_type(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let fromtype = arg_i64(args, 0);
    let st = vm.native_state_mut::<LayerState>(this)?;
    let draw_face = draw_face_of(&st);
    if draw_face == crate::render::layer_blend::DF_ADDALPHA && fromtype == crate::render::layer_blend::DF_ALPHA {
        crate::render::layer_blend::convert_alpha_to_add_alpha(&mut st.pixels);
    } else if draw_face == crate::render::layer_blend::DF_ALPHA
        && fromtype == crate::render::layer_blend::DF_ADDALPHA
    {
        crate::render::layer_blend::convert_add_alpha_to_alpha(&mut st.pixels);
    } else {
        return Err(TjsThrow::error(
            "cannot convert layer type using given direction",
        ));
    }
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_update(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    // Layer.update(): defer onPaint to the next frame completion like the
    // reference UpdateByScript() (sets CallOnPaint; scripts mutate state
    // after update() and expect onPaint to see the new state).
    if !args.is_empty() && args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    if let Ok(st) = vm.native_state_mut::<LayerState>(this) {
        st.call_on_paint = true;
    }
    mark_render(vm);
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Ordering / tree
// ---------------------------------------------------------------------------

fn set_order_index(vm: &mut Vm, this: ObjId, index: i64) -> Result<(), TjsThrow> {
    let (parent, window) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.parent, st.window)
    };
    if let Some(pid) = parent {
        let pst = vm.native_state_mut::<LayerState>(pid)?;
        if pst.absolute_order_mode {
            pst.absolute_order_mode = false;
        }
        if let Some(pos) = pst.children.iter().position(|x| *x == this) {
            pst.children.remove(pos);
            let len = pst.children.len() as i64;
            let idx = index.clamp(0, len) as usize;
            pst.children.insert(idx, this);
        }
    } else {
        if index != 0 {
            return Err(TjsThrow::error("cannot move primary or siblingless layer"));
        }
        let _ = window;
    }
    Ok(())
}

pub fn layer_move_before(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("please specify a layer"));
    };
    if vm.native_state::<LayerState>(src).is_err() {
        return Err(TjsThrow::error("please specify a layer"));
    }
    let (p_this, p_src) = (
        vm.native_state::<LayerState>(this)?.parent,
        vm.native_state::<LayerState>(src)?.parent,
    );
    if p_this != p_src || p_this.is_none() {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    }
    if let Some(pid) = p_this {
        let (this_ord, src_ord) = {
            let pst = vm.native_state::<LayerState>(pid)?;
            (
                pst.children.iter().position(|x| *x == this).unwrap_or(0) as i64,
                pst.children.iter().position(|x| *x == src).unwrap_or(0) as i64,
            )
        };
        if this_ord < src_ord {
            set_order_index(vm, this, src_ord - 1)?;
        } else {
            set_order_index(vm, this, src_ord)?;
        }
    }
    Ok(Value::Void)
}

pub fn layer_move_behind(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(src) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("please specify a layer"));
    };
    if vm.native_state::<LayerState>(src).is_err() {
        return Err(TjsThrow::error("please specify a layer"));
    }
    let (p_this, p_src) = (
        vm.native_state::<LayerState>(this)?.parent,
        vm.native_state::<LayerState>(src)?.parent,
    );
    if p_this != p_src || p_this.is_none() {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    }
    if let Some(pid) = p_this {
        let (this_ord, src_ord) = {
            let pst = vm.native_state::<LayerState>(pid)?;
            (
                pst.children.iter().position(|x| *x == this).unwrap_or(0) as i64,
                pst.children.iter().position(|x| *x == src).unwrap_or(0) as i64,
            )
        };
        if this_ord < src_ord {
            set_order_index(vm, this, src_ord - 1)?;
        } else {
            set_order_index(vm, this, src_ord + 1)?;
        }
    }
    Ok(Value::Void)
}

pub fn layer_bring_to_back(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if vm.native_state::<LayerState>(this)?.parent.is_none() {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    }
    set_order_index(vm, this, 0)?;
    Ok(Value::Void)
}

pub fn layer_bring_to_front(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(pid) = vm.native_state::<LayerState>(this)?.parent else {
        return Err(TjsThrow::error("cannot move primary or siblingless layer"));
    };
    let count = vm.native_state::<LayerState>(pid)?.children.len() as i64;
    set_order_index(vm, this, (count - 1).max(0))?;
    Ok(Value::Void)
}

pub fn layer_get_layer_at(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let exclude_self = arg_bool(args, 2, false);
    let get_disabled = arg_bool(args, 3, false);
    match get_most_front_child_at(vm, this, x, y, exclude_self, get_disabled) {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}

// ---------------------------------------------------------------------------
// Focus / capture / mode / attention
// ---------------------------------------------------------------------------

pub fn layer_focus(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let direction = arg_bool(args, 0, true);
    let win = vm.native_state::<LayerState>(this)?.window;
    let Some(win) = win else {
        return Ok(Value::Integer(0));
    };
    let ok = set_focus_to(vm, win, Some(this), direction)?;
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

pub fn layer_focus_prev(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(win) = vm.native_state::<LayerState>(this)?.window else {
        return Ok(Value::Void);
    };
    let focused = vm.native_state::<WindowState>(win)?.focused_layer;
    let l = if let Some(f) = focused {
        let cand = get_prev_focusable(vm, f)?;
        if let Some(c) = cand {
            let _ = set_focus_to(vm, win, Some(c), false)?;
        }
        cand
    } else {
        let root = root_of(vm, this);
        let first = search_first_focusable(vm, root, false);
        if let Some(f) = first {
            let _ = set_focus_to(vm, win, Some(f), false)?;
        }
        first
    };
    match l {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}

pub fn layer_focus_next(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(win) = vm.native_state::<LayerState>(this)?.window else {
        return Ok(Value::Void);
    };
    let focused = vm.native_state::<WindowState>(win)?.focused_layer;
    let l = if let Some(f) = focused {
        let cand = get_next_focusable(vm, f)?;
        if let Some(c) = cand {
            let _ = set_focus_to(vm, win, Some(c), true)?;
        }
        cand
    } else {
        let root = root_of(vm, this);
        let first = search_first_focusable(vm, root, false);
        if let Some(f) = first {
            let _ = set_focus_to(vm, win, Some(f), true)?;
        }
        first
    };
    match l {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}

pub fn get_prev_focusable(vm: &mut Vm, this: ObjId) -> Result<Option<ObjId>, TjsThrow> {
    let cand = get_prev_focusable_candidate(vm, this);
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.focus_work_layer = cand;
    }
    let arg0 = cand.map(Value::Object).unwrap_or(Value::Void);
    vm.call_method(Value::Object(this), "onSearchPrevFocusable", vec![arg0])?;
    let res = vm
        .native_state::<LayerState>(this)
        .ok()
        .and_then(|s| s.focus_work_layer);
    Ok(res)
}

pub fn get_next_focusable(vm: &mut Vm, this: ObjId) -> Result<Option<ObjId>, TjsThrow> {
    let cand = get_next_focusable_candidate(vm, this);
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.focus_work_layer = cand;
    }
    let arg0 = cand.map(Value::Object).unwrap_or(Value::Void);
    vm.call_method(Value::Object(this), "onSearchNextFocusable", vec![arg0])?;
    let res = vm
        .native_state::<LayerState>(this)
        .ok()
        .and_then(|s| s.focus_work_layer);
    Ok(res)
}

pub fn layer_set_mode(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    set_mode_layer(vm, this)?;
    Ok(Value::Void)
}

pub fn layer_remove_mode(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    remove_mode_layer(vm, this)?;
    Ok(Value::Void)
}

pub fn layer_set_attention_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let st = vm.native_state_mut::<LayerState>(this)?;
    st.attention_left = arg_i64(args, 0);
    st.attention_top = arg_i64(args, 1);
    Ok(Value::Void)
}

pub fn layer_set_cursor_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let (ox, oy) = abs_origin(vm, this);
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.mouse_x = x + ox;
        hb.mouse_y = y + oy;
    }
    Ok(Value::Void)
}

pub fn layer_release_capture(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(win) = vm.native_state::<LayerState>(this)?.window {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(win) {
            if ws.capture_layer == Some(this) {
                ws.capture_layer = None;
            }
        }
    }
    Ok(Value::Void)
}

pub fn layer_release_touch_capture(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<LayerState>(this)?;
    if args.is_empty() {
        st.touch_capture.clear();
    } else if let Some(id) = args[0].as_object() {
        let _ = id;
    } else {
        let id = arg_i64(args, 0) as u32;
        st.touch_capture.retain(|x| *x != id);
    }
    if let Some(win) = vm.native_state::<LayerState>(this)?.window {
        if let Ok(ws) = vm.native_state_mut::<WindowState>(win) {
            ws.touch_capture.retain(|(_, l)| *l != this);
        }
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Transitions
// ---------------------------------------------------------------------------

pub fn layer_begin_transition(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    // Transitions composite the layer subtree on the CPU from LayerState
    // bitmaps; flush any GPU-published frames before starting one.
    crate::render::wgpu_layers::sync_published_layers(vm);
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let with_children = match args.get(1) {
        Some(v) if !v.is_void() => tjs2::ops::truthy(v),
        _ => true,
    };
    let src = args
        .get(2)
        .and_then(|v| v.as_object())
        .ok_or_else(|| TjsThrow::error("Specify Layer class object"))?;
    if vm.native_state::<LayerState>(src).is_err() {
        return Err(TjsThrow::error("Specify Layer class object"));
    }
    if vm
        .native_state::<LayerState>(this)?
        .transition
        .as_ref()
        .map(|t| t.active)
        .unwrap_or(false)
    {
        return Err(TjsThrow::error("Current transition must be stopping"));
    }
    {
        let s = vm.native_state::<LayerState>(src)?;
        if s.transition
            .as_ref()
            .map(|t| t.active && t.src == this)
            .unwrap_or(false)
        {
            return Err(TjsThrow::error("Transition mutual source"));
        }
    }
    let (own_w, own_h, layer_type) = {
        let st = vm.native_state::<LayerState>(this)?;
        if with_children {
            (st.width, st.height, st.layer_type)
        } else {
            (st.image_width, st.image_height, st.layer_type)
        }
    };
    let (src_w, src_h) = {
        let s = vm.native_state::<LayerState>(src)?;
        if with_children {
            (s.width, s.height)
        } else {
            (s.image_width, s.image_height)
        }
    };
    let options = args.get(3).cloned().unwrap_or(Value::Void);
    let provider = crate::main::plugin::find_transition_provider(vm, &name)
        .ok_or_else(|| TjsThrow::error(format!("Cannot find transition handler {}", name)))?;
    let self_update = {
        let v = crate::main::plugin::option_value(vm, &options, "selfupdate");
        !v.is_void() && tjs2::ops::truthy(&v)
    };
    let tick_callback = {
        let v = crate::main::plugin::option_value(vm, &options, "callback");
        if v.is_void() {
            None
        } else {
            Some(v)
        }
    };
    let req = crate::main::plugin::TransitionRequest {
        options: &options,
        layer_type,
        width: own_w,
        height: own_h,
        src_width: src_w,
        src_height: src_h,
    };
    let setup = provider.start_transition(vm, &req)?;
    let start_tick = match host_handle(vm) {
        Some(h) => h.borrow().tick_ms(),
        None => 0,
    };
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.transition = Some(LayerTransition {
            method: provider.name().to_string(),
            src,
            with_children,
            start_tick,
            time_ms: setup.time_ms.max(2),
            phase: 0,
            phase_max: setup.phase_max.max(1),
            elapsed_ms: 0,
            exchange: setup.exchange,
            handler: Some(crate::main::plugin::TransitionHandlerSlot::new(setup.handler)),
            dest_obj: this,
            src_obj: Some(src),
            tick_callback,
            self_update,
            active: true,
        });
        st.transition_active = true;
    }
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_stop_transition(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let has = vm
        .native_state::<LayerState>(this)?
        .transition
        .as_ref()
        .map(|t| t.active)
        .unwrap_or(false);
    if has {
        let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
        complete_transition(vm, this, now)?;
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Assignment / misc
// ---------------------------------------------------------------------------

pub fn layer_assign_images(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    trace_layer_op("layer_assign_images", vm, this, args);
    let Some(src) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("please specify a layer"));
    };
    if src == this {
        // Self-assignment is a no-op for pixels (KAGEX EnvGraphicLayer calls
        // `assignImages(layer)` every frame after drawing). Avoid cloning the
        // whole bitmap and bumping the pixel version, which would also
        // invalidate a GPU-published frame and leave the layer blank.
        let st = vm.native_state_mut::<LayerState>(this)?;
        if st.image_width > 0 && st.image_height > 0 {
            st.apply_image_size(st.image_width, st.image_height);
        }
        st.clip_enabled = false;
        mark_render(vm);
        return Ok(Value::Void);
    }
    let (pixels, iw, ih, has_prov, province, pw, ph) = {
        let s = vm.native_state::<LayerState>(src)?;
        (
            s.pixels.clone(),
            s.image_width,
            s.image_height,
            s.has_province,
            s.province.clone(),
            s.province_w,
            s.province_h,
        )
    };
    let st = vm.native_state_mut::<LayerState>(this)?;
    st.pixels = pixels;
    st.image_width = iw;
    st.image_height = ih;
    st.has_province = has_prov;
    st.province = province;
    st.province_w = pw;
    st.province_h = ph;
    st.touch_image();
    if st.image_width > 0 && st.image_height > 0 {
        st.apply_image_size(st.image_width, st.image_height);
    }
    st.clip_enabled = false;
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_dump(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut stack = vec![(this, 0usize)];
    while let Some((id, level)) = stack.pop() {
        if let Ok(st) = vm.native_state::<LayerState>(id) {
            println!(
                "{} ({}x{}) px=({},{},{}) {} {}{} type={}",
                if st.name.is_empty() { "<noname>" } else { &st.name },
                st.width,
                st.height,
                st.left,
                st.top,
                st.image_width,
                st.image_height,
                if st.visible { "visible" } else { "invisible" },
                if st.face == 2 { "mask" } else { "" },
                st.layer_type
            );
            for c in st.children.iter().rev() {
                stack.push((*c, level + 1));
            }
        }
    }
    Ok(Value::Void)
}

pub fn layer_copy_to_bitmap(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(bid) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("too few arguments"));
    };
    let (px, w, h) = {
        let st = vm.native_state::<LayerState>(this)?;
        if st.image_width <= 0 || st.image_height <= 0 {
            return Err(TjsThrow::error("not drawable layer type"));
        }
        (st.pixels.clone(), st.image_width, st.image_height)
    };
    if vm.native_state::<crate::classes::bitmap::BitmapState>(bid).is_err() {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let bs = vm.native_state_mut::<crate::classes::bitmap::BitmapState>(bid)?;
    bs.width = w;
    bs.height = h;
    bs.pixels = px;
    Ok(Value::Void)
}

pub fn layer_copy_from_bitmap(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(bid) = args.first().and_then(|v| v.as_object()) else {
        return Err(TjsThrow::error("too few arguments"));
    };
    let (px, w, h) = {
        let bs = vm.native_state::<crate::classes::bitmap::BitmapState>(bid)
            .map_err(|_| TjsThrow::error("invalid parameter"))?;
        (bs.pixels.clone(), bs.width, bs.height)
    };
    // Reference `AssignMainImageWithUpdate`: replacing the main image with a
    // Bitmap adopts that bitmap's dimensions (InternalSetImageSize) and resets
    // the clip rect; callers then call setSizeToImageSize() themselves.
    let st = vm.native_state_mut::<LayerState>(this)?;
    st.image_width = w;
    st.image_height = h;
    st.image_left = 0;
    st.image_top = 0;
    st.pixels = px;
    st.clip_enabled = false;
    st.touch_image();
    mark_render(vm);
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

pub fn ev_on_hit_test(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let b = tjs2::ops::truthy(&args[2]);
    vm.native_state_mut::<LayerState>(this)?.hit_test_work = b;
    Ok(Value::Void)
}

pub fn ev_on_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onClick", args, &["x", "y"])
}
pub fn ev_on_double_click(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onDoubleClick", args, &["x", "y"])
}
pub fn ev_on_mouse_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseDown", args, &["x", "y", "button", "shift"])
}
pub fn ev_on_mouse_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseUp", args, &["x", "y", "button", "shift"])
}
pub fn ev_on_mouse_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseMove", args, &["x", "y", "shift"])
}
pub fn ev_on_mouse_enter(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseEnter", args, &[])
}
pub fn ev_on_mouse_leave(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseLeave", args, &[])
}
pub fn ev_on_touch_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTouchDown", args, &["x", "y", "cx", "cy", "id"])
}
pub fn ev_on_touch_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTouchUp", args, &["x", "y", "cx", "cy", "id"])
}
pub fn ev_on_touch_move(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTouchMove", args, &["x", "y", "cx", "cy", "id"])
}
pub fn ev_on_touch_scaling(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTouchScaling", args, &["startdistance", "currentdistance", "cx", "cy", "flag"])
}
pub fn ev_on_touch_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTouchRotate", args, &["startangle", "currentangle", "distance", "cx", "cy", "flag"])
}
pub fn ev_on_multi_touch(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMultiTouch", args, &[])
}
pub fn ev_on_mouse_wheel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onMouseWheel", args, &["shift", "delta", "x", "y"])
}
pub fn ev_on_key_down(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onKeyDown", args, &["key", "shift", "process"])?;
    let process = arg_bool(args, 2, true);
    if process {
        let key = arg_i64(args, 0);
        let shift = arg_i64(args, 1);
        default_key_down(vm, this, key, shift)?;
    }
    Ok(Value::Void)
}
pub fn ev_on_key_up(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onKeyUp", args, &["key", "shift", "process"])?;
    let process = arg_bool(args, 2, true);
    if process {
        let key = arg_i64(args, 0);
        let shift = arg_i64(args, 1);
        default_key_up(vm, this, key, shift)?;
    }
    Ok(Value::Void)
}
pub fn ev_on_key_press(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    // `key` is the UTF-8 character (as in the original) or an integer code.
    dispatch_layer_event(vm, this, "onKeyPress", args, &["key", "process"])?;
    let process = if args.len() < 2 {
        true
    } else {
        tjs2::ops::truthy(&args[1])
    };
    if process {
        let code = match args.first() {
            Some(Value::String(s)) => s.chars().next().map(|c| c as i64).unwrap_or(0),
            Some(v) => tjs2::ops::to_integer(v),
            None => 0,
        };
        default_key_press(vm, this, code)?;
    }
    Ok(Value::Void)
}

pub fn default_key_down(vm: &mut Vm, this: ObjId, key: i64, shift: i64) -> Result<(), TjsThrow> {
    let Some(owner) = vm.native_state::<LayerState>(this)?.window else {
        return Ok(());
    };
    let no_shift = (shift & 0x07) == 0;
    if (key == 0x09 || key == 0x27 || key == 0x28) && no_shift {
        // [TAB] [<RIGHT>] [<DOWN>] : next focusable
        let _ = crate::classes::layer_input::mgr_focus_next(vm, owner)?;
    } else if (key == 0x09 && (shift & 0x01) != 0 && (shift & 0x06) == 0)
        || key == 0x25
        || key == 0x26
    {
        // [SHIFT]+[TAB] [<LEFT>] [<UP>] : previous focusable
        let _ = crate::classes::layer_input::mgr_focus_prev(vm, owner)?;
    } else if (key == 0x0d || key == 0x1b) && no_shift {
        // [ENTER] or [ESC] : pass to parent layer
        let parent = vm.native_state::<LayerState>(this)?.parent;
        if let Some(p) = parent {
            if node_enabled(vm, p) {
                let _ = vm.call_method(
                    Value::Object(p),
                    "onKeyDown",
                    vec![Value::Integer(key), Value::Integer(shift), Value::bool(true)],
                )?;
            }
        }
    }
    Ok(())
}

pub fn default_key_up(vm: &mut Vm, this: ObjId, key: i64, shift: i64) -> Result<(), TjsThrow> {
    if vm.native_state::<LayerState>(this)?.window.is_none() {
        return Ok(());
    }
    let no_shift = (shift & 0x07) == 0;
    if (key == 0x0d || key == 0x1b) && no_shift {
        let parent = vm.native_state::<LayerState>(this)?.parent;
        if let Some(p) = parent {
            if node_enabled(vm, p) {
                let _ = vm.call_method(
                    Value::Object(p),
                    "onKeyUp",
                    vec![Value::Integer(key), Value::Integer(shift), Value::bool(true)],
                )?;
            }
        }
    }
    Ok(())
}

pub fn default_key_press(vm: &mut Vm, this: ObjId, key: i64) -> Result<(), TjsThrow> {
    if vm.native_state::<LayerState>(this)?.window.is_none() {
        return Ok(());
    }
    if key == 13 || key == 0x1b {
        let parent = vm.native_state::<LayerState>(this)?.parent;
        if let Some(p) = parent {
            if node_enabled(vm, p) {
                let s = char::from_u32(key as u32)
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                let _ = vm.call_method(
                    Value::Object(p),
                    "onKeyPress",
                    vec![Value::string(s), Value::bool(true)],
                )?;
            }
        }
    }
    Ok(())
}

pub fn ev_on_blur(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    // C++ FireBlur posts "onBlur" with prevfocused (actually new focused)
    dispatch_layer_event(vm, this, "onBlur", args, &["focused"])
}
pub fn ev_on_focus(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onFocus", args, &["blurred", "direction"])
}
pub fn ev_on_node_enabled(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onNodeEnabled", args, &[])
}
pub fn ev_on_node_disabled(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onNodeDisabled", args, &[])
}
pub fn ev_on_paint(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onPaint", args, &[])
}
pub fn ev_on_transition_completed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onTransitionCompleted", args, &["dest", "src"])
}

fn set_focus_work_from_args(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<(), TjsThrow> {
    let target = args.first().and_then(|v| {
        if v.is_void() {
            None
        } else {
            v.as_object()
        }
    });
    if let Some(t) = target {
        if vm.native_state::<LayerState>(t).is_err() {
            return Err(TjsThrow::error("please specify a layer"));
        }
    }
    vm.native_state_mut::<LayerState>(this)?.focus_work_layer = target;
    Ok(())
}

pub fn ev_on_search_prev_focusable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onSearchPrevFocusable", args, &["layer"])?;
    set_focus_work_from_args(vm, this, args)?;
    Ok(Value::Void)
}
pub fn ev_on_search_next_focusable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onSearchNextFocusable", args, &["layer"])?;
    set_focus_work_from_args(vm, this, args)?;
    Ok(Value::Void)
}
pub fn ev_on_before_focus(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dispatch_layer_event(vm, this, "onBeforeFocus", args, &["layer", "blurred", "direction"])?;
    set_focus_work_from_args(vm, this, args)?;
    Ok(Value::Void)
}

pub fn layer_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

/// Create a Font object using the host's default face.
pub fn new_default_font_value(vm: &mut Vm) -> Result<Value, TjsThrow> {
    let f = crate::classes::font::new_font_instance(vm)?;
    if let Some(h) = host_handle(vm) {
        let face = h.borrow().default_face.clone();
        if let Some(face) = face {
            if let Ok(fst) = vm.native_state_mut::<crate::classes::font::FontState>(f) {
                if fst.face.is_empty() {
                    fst.face = face;
                }
            }
        }
    }
    Ok(Value::Object(f))
}

pub fn layer_fetch_image_size(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    match read_image_header_size(vm, &name) {
        Some((w, h)) => {
            let arr = tjs2::new_array(vm, vec![Value::Integer(w), Value::Integer(h)]);
            Ok(arr)
        }
        None => Ok(Value::Void),
    }
}
