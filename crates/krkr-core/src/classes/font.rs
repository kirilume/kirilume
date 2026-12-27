//! Font native class and font helpers.

use std::rc::Rc;

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::bitmap::new_rect_value;
use crate::main::host::{arg_f64, arg_i64, arg_str, host_handle, Host};
use crate::media::font::prerender::{PrerenderFont, PrerenderKey};
use crate::media::font::{load_font_bytes, load_font_bytes_at, LoadedFont};
use crate::render::{text_height, text_width};

const TVP_TF_ITALIC: u32 = 0x0100;
const TVP_TF_BOLD: u32 = 0x0200;
const TVP_TF_UNDERLINE: u32 = 0x0400;
const TVP_TF_STRIKEOUT: u32 = 0x0800;
const TVP_TF_FONTFILE: u32 = 0x1000;

/// Logical `tTVPFont` identity used to look up mapped pre-rendered fonts.
pub fn font_prerender_key(st: &FontState) -> PrerenderKey {
    let mut flags = 0u32;
    if st.italic {
        flags |= TVP_TF_ITALIC;
    }
    if st.bold {
        flags |= TVP_TF_BOLD;
    }
    if st.underline {
        flags |= TVP_TF_UNDERLINE;
    }
    if st.strikeout {
        flags |= TVP_TF_STRIKEOUT;
    }
    if st.face_is_file_name {
        flags |= TVP_TF_FONTFILE;
    }
    PrerenderKey {
        face: st.face.clone(),
        height: st.height,
        flags,
        angle: st.angle.round() as i64,
    }
}

pub fn prerender_for(host: &Host, st: &FontState) -> Option<Rc<PrerenderFont>> {
    host.prerendered_fonts
        .get(&font_prerender_key(st))
        .cloned()
}

#[derive(Clone)]
pub struct FontState {
    pub face: String,
    pub height: i64,
    pub bold: bool,
    pub italic: bool,
    pub strikeout: bool,
    pub underline: bool,
    /// Rotation angle in 1/10 degrees (TJS convention; 2700 = 270 degrees).
    pub angle: f64,
    pub face_is_file_name: bool,
    pub prerendered_font: Option<String>,
}

impl tjs2::NativeState for FontState {}

impl Default for FontState {
    fn default() -> Self {
        FontState {
            face: String::new(),
            height: -12,
            bold: false,
            italic: false,
            strikeout: false,
            underline: false,
            angle: 0.0,
            face_is_file_name: false,
            prerendered_font: None,
        }
    }
}

impl FontState {
    pub fn pixel_size(&self) -> f32 {
        self.height.abs().max(1) as f32
    }
}

/// Pick the loaded font best matching `face`, following the reference
/// `TVPGetBeingFont`: comma separated candidates, the first existing font name
/// wins, otherwise the default font is used. A leading '@' selects the vertical
/// face.
pub fn pick_font<'a>(host: &'a Host, face: &str) -> Option<&'a LoadedFont> {
    let find = |name: &str| -> Option<&'a LoadedFont> {
        let name = name.trim().strip_prefix('@').unwrap_or(name.trim());
        if name.is_empty() {
            return None;
        }
        host.fonts.iter().find(|f| {
            f.face.eq_ignore_ascii_case(name)
                || f.names.iter().any(|n| n.eq_ignore_ascii_case(name))
        })
    };
    let raw = face.trim();
    let raw = raw.strip_prefix('@').unwrap_or(raw);
    for cand in raw.split(',') {
        if let Some(f) = find(cand) {
            return Some(f);
        }
    }
    // `faceIsFileName`-style storage file names.
    if !raw.is_empty() {
        let local = crate::filesystem::storage::StorageManager::get_local_name(raw);
        if let Some(f) = find(&local) {
            return Some(f);
        }
    }
    default_font(host)
}

/// The default/fallback font (`TVPGetDefaultFontName`): project `default.*`
/// when present, otherwise the built-in Droid Sans Fallback.
pub fn default_font<'a>(host: &'a Host) -> Option<&'a LoadedFont> {
    if let Some(def) = &host.default_face {
        if let Some(f) = host.fonts.iter().find(|f| {
            f.face.eq_ignore_ascii_case(def)
                || f.names.iter().any(|n| n.eq_ignore_ascii_case(def))
        }) {
            return Some(f);
        }
    }
    host.fonts
        .iter()
        .find(|f| f.face.eq_ignore_ascii_case("Droid Sans Fallback"))
        .or_else(|| host.fonts.first())
}

/// Lazily load a font referenced by file name from storage, or locate an
/// installed system font by (localized) face name.
pub fn ensure_face_loaded(host: &mut Host, face: &str) {
    ensure_default_fonts_loaded(host);
    let name = face.strip_prefix('@').unwrap_or(face);
    let is_loaded = |fonts: &[LoadedFont]| {
        fonts.iter().any(|f| {
            f.face.eq_ignore_ascii_case(name)
                || f.names.iter().any(|n| n.eq_ignore_ascii_case(name))
        })
    };
    if name.is_empty() || is_loaded(&host.fonts) || host.font_faces_missing.contains(name) {
        return;
    }
    let mut loaded_any = false;
    let lower = name.to_lowercase();
    if lower.ends_with(".ttf")
        || lower.ends_with(".otf")
        || lower.ends_with(".ttc")
        || lower.ends_with(".otc")
    {
        if let Some(data) = host.storage.read(name) {
            if let Some(mut loaded) = load_font_bytes(data) {
                let detected = loaded.face.clone();
                if !loaded.names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                    loaded.names.push(name.to_string());
                }
                host.fonts.push(loaded);
                host.font_faces_missing.clear();
                loaded_any = true;
                if host.default_face.is_none() {
                    host.default_face = Some(detected);
                }
                return;
            }
        }
    } else if !host.project_font_loaded {
        if let Some((path, index, names)) =
            crate::media::font::system::find_system_font(name)
        {
            if let Ok(data) = std::fs::read(&path) {
                if let Some(mut loaded) = load_font_bytes_at(data, index) {
                    for n in names {
                        if !loaded.names.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
                            loaded.names.push(n);
                        }
                    }
                    if !loaded.names.iter().any(|x| x.eq_ignore_ascii_case(name)) {
                        loaded.names.push(name.to_string());
                    }
                    host.fonts.push(loaded);
                    host.font_faces_missing.clear();
                    loaded_any = true;
                    if host.default_face.is_none() {
                        host.default_face = Some(name.to_string());
                    }
                }
            }
        }
    }
    if !loaded_any && !is_loaded(&host.fonts) {
        host.font_faces_missing.insert(name.to_string());
    }
}

/// `TVPInitFontNames`: project `default.ttf/ttc/otf/otc` becomes the default
/// font (localized family names are registered); only when no project default
/// font exists does the engine fall back to an installed system font.
pub fn ensure_default_fonts_loaded(host: &mut Host) {
    if host.fonts_initialized {
        return;
    }
    host.fonts_initialized = true;
    for ext in ["default.ttf", "default.ttc", "default.otf", "default.otc"] {
        if let Some(data) = host.storage.read(ext) {
            if let Some(loaded) = load_font_bytes(data) {
                let detected = loaded.face.clone();
                host.fonts.push(loaded);
                host.font_faces_missing.clear();
                host.default_face = Some(detected);
                host.project_font_loaded = true;
                return;
            }
        }
    }
    if !host.fonts.is_empty() {
        if host.default_face.is_none() {
            host.default_face = Some(host.fonts[0].face.clone());
        }
        return;
    }
    load_default_font(host);
}

/// Load the embedded fallback font (`DroidSansFallback.ttf`), matching
/// reference `TVPInitFontNames` when the project provides no `default.*`.
fn load_default_font(host: &mut Host) {
    if let Some(loaded) = load_font_bytes(crate::media::font::DEFAULT_FONT_DATA.to_vec()) {
        let detected = loaded.face.clone();
        host.fonts.push(loaded);
        host.font_faces_missing.clear();
        if host.default_face.is_none() {
            host.default_face = Some(detected);
        }
    }
}

/// Create a new `Font` native instance with default state.
pub fn new_font_instance(vm: &mut Vm) -> Result<ObjId, TjsThrow> {
    vm.new_native_instance(&FONT_CLASS, Box::new(FontState::default()))
}

fn resolve_font<'a>(
    vm: &Vm,
    st: &FontState,
) -> Option<(crate::main::host::HostHandle, &'a LoadedFont)>
where
    'a: 'a,
{
    let _ = (vm, st);
    None
}

fn lookup_metrics(
    vm: &mut Vm,
    st: &FontState,
    text: &str,
) -> (f32, f32, i64, f64) {
    let px = st.pixel_size();
    let abs_h = st.height.abs().max(1);
    let h = host_handle(vm);
    if let Some(h) = h {
        {
            let mut hb = h.borrow_mut();
            ensure_face_loaded(&mut hb, &st.face);
        }
        let hb = h.borrow();
        let lf = pick_font(&hb, &st.face);
        let fb_font = default_font(&hb).map(|f| &f.font);
        if let Some(pf) = prerender_for(&hb, st) {
            // `tTVPNativeBaseBitmap::GetTextSize`: mapped characters advance
            // by `item->Inc`, others fall back to the rasterizer extent.
            let mut w = 0i64;
            for ch in text.chars() {
                let pre = if (ch as u32) <= 0xFFFF {
                    pf.find(ch as u16)
                } else {
                    None
                };
                match pre {
                    Some(i) => w += pf.item(i).inc as i64,
                    None => {
                        w += match lf {
                            Some(f) => crate::render::glyph_advance_px_fb(
                                &f.font, fb_font, ch, px, st.bold,
                            ),
                            None => px.round() as i64,
                        };
                    }
                }
            }
            let th = match lf {
                Some(f) => text_height(&f.font, px, text),
                None => text.split('\n').count().max(1) as f32 * px,
            };
            return (w as f32, th, abs_h, st.angle);
        }
        if let Some(lf) = lf {
            return (
                crate::render::text_width_styled_fb(&lf.font, fb_font, px, text, st.bold),
                text_height(&lf.font, px, text),
                abs_h,
                st.angle,
            );
        }
    }
    (
        text.chars().count() as f32 * px,
        px,
        abs_h,
        st.angle,
    )
}

fn font_get_width(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (w, _, _, _) = lookup_metrics(vm, &st, &text);
    Ok(Value::Integer(w.round() as i64))
}

fn font_get_height(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (_, th, abs_h, _) = lookup_metrics(vm, &st, &text);
    let lines = text.split('\n').count().max(1) as f32;
    let h = if lines > 1.0 {
        th.round() as i64
    } else {
        abs_h
    };
    Ok(Value::Integer(h))
}

fn font_get_esc_width_x(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (w, _, _, angle) = lookup_metrics(vm, &st, &text);
    let theta = angle * std::f64::consts::PI / 1800.0;
    Ok(Value::Real(theta.cos() * w as f64))
}
fn font_get_esc_width_y(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (w, _, _, angle) = lookup_metrics(vm, &st, &text);
    let theta = angle * std::f64::consts::PI / 1800.0;
    Ok(Value::Real(theta.sin() * -(w as f64)))
}
fn font_get_esc_height_x(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (_, _, abs_h, angle) = lookup_metrics(vm, &st, &text);
    let theta = angle * std::f64::consts::PI / 1800.0;
    Ok(Value::Real(theta.sin() * abs_h as f64))
}
fn font_get_esc_height_y(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (_, _, abs_h, angle) = lookup_metrics(vm, &st, &text);
    let theta = angle * std::f64::consts::PI / 1800.0;
    Ok(Value::Real(theta.cos() * abs_h as f64))
}

fn font_glyph_draw_rect(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let (w, th, abs_h, _) = lookup_metrics(vm, &st, &text);
    let lines = text.split('\n').count().max(1) as f32;
    let height = if lines > 1.0 {
        th.round() as i64
    } else {
        abs_h
    };
    Ok(new_rect_value(vm, 0, 0, w.round() as i64, height))
}

fn font_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn font_do_user_select(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    // Original implementation is a TODO returning 0.
    Ok(Value::Integer(0))
}

fn font_get_list(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let _flags = arg_i64(args, 0);
    let names: Vec<String> = match host_handle(vm) {
        Some(h) => h.borrow().fonts.iter().map(|f| f.face.clone()).collect(),
        None => Vec::new(),
    };
    let items: Vec<Value> = names.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

fn font_map_prerendered(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let st = vm.native_state::<FontState>(this)?.clone();
    let key = font_prerender_key(&st);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let (placed, data) = {
        let placed = crate::main::plugin::storage_placed_path_vm(vm, &name);
        let placed = if placed.is_empty() { name.clone() } else { placed };
        let data = crate::main::plugin::storage_read_vm(vm, &name);
        (placed, data)
    };
    let Some(bytes) = data else {
        return Err(TjsThrow::error(format!("Cannot open storage {}", name)));
    };
    if bytes.is_empty() {
        return Err(TjsThrow::error(
            "Prerendered font mapping failed : File size is zero",
        ));
    }
    let Some(pf) = PrerenderFont::load(&bytes) else {
        return Err(TjsThrow::error(format!(
            "Prerendered font mapping failed : Invalid pre-rendered font file {}",
            name
        )));
    };
    h.borrow_mut().prerendered_fonts.insert(key.clone(), Rc::new(pf));
    vm.native_state_mut::<FontState>(this)?.prerendered_font = Some(placed);
    Ok(Value::Void)
}
fn font_unmap_prerendered(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<FontState>(this)?.clone();
    let key = font_prerender_key(&st);
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().prerendered_fonts.remove(&key);
    }
    vm.native_state_mut::<FontState>(this)?.prerendered_font = None;
    Ok(Value::Void)
}

fn font_get_face(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<FontState>(this)?.face.clone()))
}
fn font_set_face(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    vm.native_state_mut::<FontState>(this)?.face = s;
    Ok(())
}
fn font_get_height_prop(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<FontState>(this)?.height))
}
fn font_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    // TVP2 does not support negative value of height.
    let h = tjs2::ops::to_integer(&val).abs();
    vm.native_state_mut::<FontState>(this)?.height = h;
    Ok(())
}
fn font_get_bold(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<FontState>(this)?.bold))
}
fn font_set_bold(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontState>(this)?.bold = tjs2::ops::truthy(&val);
    Ok(())
}
fn font_get_italic(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<FontState>(this)?.italic))
}
fn font_set_italic(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontState>(this)?.italic = tjs2::ops::truthy(&val);
    Ok(())
}
fn font_get_strikeout(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<FontState>(this)?.strikeout))
}
fn font_set_strikeout(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontState>(this)?.strikeout = tjs2::ops::truthy(&val);
    Ok(())
}
fn font_get_underline(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<FontState>(this)?.underline))
}
fn font_set_underline(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontState>(this)?.underline = tjs2::ops::truthy(&val);
    Ok(())
}
fn font_get_angle(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<FontState>(this)?.angle))
}
fn font_set_angle(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let mut angle = tjs2::ops::to_integer(&val) % 3600;
    if angle < 0 {
        angle += 3600;
    }
    vm.native_state_mut::<FontState>(this)?.angle = angle as f64;
    Ok(())
}
fn font_get_face_is_filename(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<FontState>(this)?.face_is_file_name))
}
fn font_set_face_is_filename(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<FontState>(this)?.face_is_file_name = tjs2::ops::truthy(&val);
    Ok(())
}

fn font_get_rasterizer(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().font_rasterizer;
    Ok(Value::Integer(v))
}
fn font_set_rasterizer(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().font_rasterizer = tjs2::ops::to_integer(&val);
    Ok(())
}
fn font_get_default_face_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().default_face.clone().unwrap_or_default();
    Ok(Value::string(v))
}
fn font_set_default_face_name(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    // The reference setter accepts and ignores assignments.
    Ok(())
}

/// Resolve a font for rendering from a layer's Font object (if any).
pub fn layer_font_state(vm: &Vm, font_obj: Option<ObjId>) -> FontState {
    match font_obj {
        Some(fid) => vm
            .native_state::<FontState>(fid)
            .cloned()
            .unwrap_or_default(),
        None => FontState::default(),
    }
}

/// Helper for img/font width from raw face/height values (used by Layer).
pub fn measure_width(host: &Host, face: &str, height: i64, text: &str) -> f32 {
    let px = height.abs().max(1) as f32;
    match pick_font(host, face) {
        Some(lf) => {
            let fb = default_font(host).map(|f| &f.font);
            crate::render::text_width_styled_fb(&lf.font, fb, px, text, false)
        }
        None => text.chars().count() as f32 * px,
    }
}

native_class! {
    class FontImpl: FONT_CLASS {
        name: "Font";
        state: FontState;
        members: {
            (method "finalize" => font_noop),
            (method "getTextWidth" => font_get_width),
            (method "getTextHeight" => font_get_height),
            (method "getEscWidthX" => font_get_esc_width_x),
            (method "getEscWidthY" => font_get_esc_width_y),
            (method "getEscHeightX" => font_get_esc_height_x),
            (method "getEscHeightY" => font_get_esc_height_y),
            (method "getGlyphDrawRect" => font_glyph_draw_rect),
            (method "doUserSelect" => font_do_user_select),
            (method "getList" => font_get_list),
            (method "mapPrerenderedFont" => font_map_prerendered),
            (method "unmapPrerenderedFont" => font_unmap_prerendered),
            (static method "getFontList" => font_get_list),
            (getter "face" => font_get_face),
            (setter "face" => font_set_face),
            (getter "height" => font_get_height_prop),
            (setter "height" => font_set_height),
            (getter "bold" => font_get_bold),
            (setter "bold" => font_set_bold),
            (getter "italic" => font_get_italic),
            (setter "italic" => font_set_italic),
            (getter "strikeout" => font_get_strikeout),
            (setter "strikeout" => font_set_strikeout),
            (getter "underline" => font_get_underline),
            (setter "underline" => font_set_underline),
            (getter "angle" => font_get_angle),
            (setter "angle" => font_set_angle),
            (getter "faceIsFileName" => font_get_face_is_filename),
            (setter "faceIsFileName" => font_set_face_is_filename),
            (static getter "rasterizer" => font_get_rasterizer),
            (static setter "rasterizer" => font_set_rasterizer),
            (static getter "defaultFaceName" => font_get_default_face_name),
            (static setter "defaultFaceName" => font_set_default_face_name),
        }
    }
}

#[allow(dead_code)]
fn _unused(vm: &mut Vm, _this: ObjId, args: &[Value]) {
    let _ = arg_f64(args, 0);
    let _ = resolve_font(vm, &FontState::default());
    let _ = text_height;
}
