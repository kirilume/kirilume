//! Rust port of the original internal `textrender.dll` plugin
//! (`engine/krkr/src/plugins/textrender.cpp`): the `TextRenderBase` native
//! text-layout engine used by KAGEX-style `TextRender.tjs`.

use krkr_core::classes::font::{ensure_face_loaded, pick_font};
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

const FOLLOWING: &str = r#"%),:;]}｡｣ﾞﾟ。，、．：；゛゜ヽヾゝゞ々’”）〕］｝〉》」』】°′″℃￠％‰　!.?､･ｧｨｩｪｫｬｭｮｯｰ・？！ーぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ"#;
const LEADING: &str = r#"\$([{｢‘“（〔［｛〈《「『【￥＄￡"#;
const BEGIN_SET: &str = r#"「『（‘“〔［｛〈《"#;
const END_SET: &str = r#"」』）’”〕］｝〉》"#;

#[derive(Clone)]
struct TextStyle {
    face: String,
    bold: bool,
    italic: bool,
    fontsize: i64,
    bigfontsize: i64,
    smallfontsize: i64,
    rubysize: i64,
    rubyoffset: i64,
    color: u32,
    shadow: bool,
    shadowcolor: u32,
    shadowdiff: i64,
    edge: bool,
    edgecolor: u32,
    linespacing: i64,
    pitch: i64,
    linesize: i64,
    align: i64,
    valign: i64,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            face: "user".to_string(),
            bold: false,
            italic: false,
            fontsize: 24,
            bigfontsize: 48,
            smallfontsize: 12,
            rubysize: 10,
            rubyoffset: -2,
            color: 0x00ffffff,
            shadow: true,
            shadowcolor: 0xff000000,
            shadowdiff: 0,
            edge: false,
            edgecolor: 0xff0080ff,
            linespacing: 6,
            pitch: 0,
            linesize: 0,
            align: -1,
            valign: -1,
        }
    }
}

#[derive(Clone)]
struct RenderOptions {
    following: String,
    leading: String,
    begin: String,
    end: String,
    vertical: bool,
    kinsoku_max: i64,
    word_break: i64,
    width_time_scale: f64,
    ignore_color: bool,
    ignore_size: bool,
    ignore_delay: bool,
    ignore_over: bool,
    ignore_overy: bool,
    ignore_overx: bool,
    ignore_ruby: bool,
    ignore_type: bool,
    ignore_face: bool,
    ignore_style: bool,
    ignore_xr: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            following: FOLLOWING.to_string(),
            leading: LEADING.to_string(),
            begin: BEGIN_SET.to_string(),
            end: END_SET.to_string(),
            vertical: false,
            kinsoku_max: 0,
            word_break: 0,
            width_time_scale: 0.0,
            ignore_color: false,
            ignore_size: false,
            ignore_delay: false,
            ignore_over: false,
            ignore_overy: false,
            ignore_overx: false,
            ignore_ruby: false,
            ignore_type: false,
            ignore_face: false,
            ignore_style: false,
            ignore_xr: false,
        }
    }
}

#[derive(Clone, Default)]
struct RubyPart {
    text: String,
    x: f64,
    y: f64,
    size: f64,
}

#[derive(Clone)]
struct Character {
    graph: bool,
    vertical: bool,
    bold: bool,
    italic: bool,
    face: String,
    text: String,
    x: f64,
    y: f64,
    cw: f64,
    size: f64,
    color: u32,
    shadow: bool,
    shadowcolor: u32,
    shadowdiff: i64,
    edge: bool,
    edgecolor: u32,
    delay: f64,
    time: f64,
    link: i64,
    link_name: String,
    ruby: Vec<RubyPart>,
    pitch_after: f64,
    line_spacing: i64,
}

impl Default for Character {
    fn default() -> Self {
        Character {
            graph: false,
            vertical: false,
            bold: false,
            italic: false,
            face: "user".to_string(),
            text: String::new(),
            x: 0.0,
            y: 0.0,
            cw: 0.0,
            size: 0.0,
            color: 0x00ffffff,
            shadow: false,
            shadowcolor: 0x000000,
            shadowdiff: 0,
            edge: false,
            edgecolor: 0x000000,
            delay: 0.0,
            time: 0.0,
            link: -1,
            link_name: String::new(),
            ruby: Vec::new(),
            pitch_after: 0.0,
            line_spacing: 0,
        }
    }
}

#[derive(Clone, Default)]
struct KeyWait {
    pos: i64,
    time: f64,
}

#[derive(Clone)]
struct TextLine {
    start: usize,
    end: usize,
    pos: f64,
    advance: f64,
    indent: i64,
    open: bool,
}

impl Default for TextLine {
    fn default() -> Self {
        TextLine {
            start: 0,
            end: 0,
            pos: 0.0,
            advance: 0.0,
            indent: 0,
            open: true,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct LinkRect {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

const NO_LINE: usize = usize::MAX;

struct TextState {
    box_width: i64,
    box_height: i64,
    box_left: f64,
    box_top: f64,
    vertical: bool,
    default: TextStyle,
    state: TextStyle,
    options: RenderOptions,
    chars: Vec<Character>,
    lines: Vec<TextLine>,
    open_line: usize,
    cursor: f64,
    indent: i64,
    auto_indent: i64,
    is_beginning_of_line: bool,
    key_waits: Vec<KeyWait>,
    link_names: Vec<String>,
    current_link: i64,
    render_text: String,
    elapsed: f64,
    per_char_delay: f64,
    render_delay: f64,
    time_scale: f64,
    font_scale: f64,
    render_left: f64,
    render_top: f64,
    render_right: f64,
    render_bottom: f64,
    max_scroll_offset: i64,
    max_scroll_line: i64,
    overflow: bool,
    render_over: bool,
    offset_x: f64,
    offset_y: f64,
    pending_ruby: Option<String>,
    pending_ruby_count: i64,
    pending_ruby_chars: Vec<char>,
    pending_ruby_char_index: usize,
    link_rects: Vec<Vec<LinkRect>>,
    // owner (TJS object) is only "attached" while render() runs, matching the
    // reference m_owner set in cb_render.
    owner_active: bool,
    in_font_notify: bool,
    font_notify_dirty: bool,
    last_font_notify: String,
}

impl TextState {
    fn new() -> Self {
        let default = TextStyle::default();
        TextState {
            box_width: 0,
            box_height: 0,
            box_left: 0.0,
            box_top: 0.0,
            vertical: false,
            state: default.clone(),
            default,
            options: RenderOptions::default(),
            chars: Vec::new(),
            lines: Vec::new(),
            open_line: NO_LINE,
            cursor: 0.0,
            indent: 0,
            auto_indent: 0,
            is_beginning_of_line: true,
            key_waits: Vec::new(),
            link_names: Vec::new(),
            current_link: -1,
            render_text: String::new(),
            elapsed: 0.0,
            per_char_delay: 0.0,
            render_delay: 0.0,
            time_scale: 1.0,
            font_scale: 1.0,
            render_left: 0.0,
            render_top: 0.0,
            render_right: 0.0,
            render_bottom: 0.0,
            max_scroll_offset: 0,
            max_scroll_line: 0,
            overflow: false,
            render_over: false,
            offset_x: 0.0,
            offset_y: 0.0,
            pending_ruby: None,
            pending_ruby_count: 0,
            pending_ruby_chars: Vec::new(),
            pending_ruby_char_index: 0,
            link_rects: Vec::new(),
            owner_active: false,
            in_font_notify: false,
            font_notify_dirty: true,
            last_font_notify: String::new(),
        }
    }

    fn cur_font_size(&self) -> f64 {
        let scale = if self.font_scale <= 0.0 { 1.0 } else { self.font_scale };
        self.state.fontsize as f64 * scale
    }

    fn scaled_font_size(&self, size: i64) -> f64 {
        let scale = if self.font_scale <= 0.0 { 1.0 } else { self.font_scale };
        size as f64 * scale
    }
}

struct TextRenderSlot {
    state: Option<TextState>,
}

impl tjs2::NativeState for TextRenderSlot {}

impl Default for TextRenderSlot {
    fn default() -> Self {
        TextRenderSlot {
            state: Some(TextState::new()),
        }
    }
}

fn take_state(vm: &mut Vm, this: ObjId) -> Result<TextState, TjsThrow> {
    vm.native_state_mut::<TextRenderSlot>(this)?
        .state
        .take()
        .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))
}

fn restore_state(vm: &mut Vm, this: ObjId, state: TextState) {
    if let Ok(slot) = vm.native_state_mut::<TextRenderSlot>(this) {
        slot.state = Some(state);
    }
}

fn tr_construct(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<TextRenderSlot>(this)?;
    st.state = Some(TextState::new());
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// TJS dict helpers
// ---------------------------------------------------------------------------

fn prop_get(vm: &mut Vm, obj: &Value, name: &str) -> Option<Value> {
    if obj.as_object().is_none() {
        return None;
    }
    let v = vm.get_prop_value(obj, name).unwrap_or(Value::Void);
    if v.is_void() {
        None
    } else {
        Some(v)
    }
}

fn dict_read_int(vm: &mut Vm, obj: &Value, name: &str) -> Option<i64> {
    prop_get(vm, obj, name).map(|v| tjs2::ops::to_integer(&v))
}

fn dict_read_real(vm: &mut Vm, obj: &Value, name: &str) -> Option<f64> {
    prop_get(vm, obj, name).map(|v| tjs2::ops::to_real(&v))
}

fn dict_read_bool(vm: &mut Vm, obj: &Value, name: &str, out: &mut bool) -> bool {
    match prop_get(vm, obj, name) {
        Some(v) => {
            *out = tjs2::ops::to_integer(&v) != 0;
            true
        }
        None => false,
    }
}

fn dict_read_string(vm: &mut Vm, obj: &Value, name: &str, out: &mut String) -> bool {
    match prop_get(vm, obj, name) {
        Some(v) => {
            *out = tjs2::ops::to_string(&v);
            true
        }
        None => false,
    }
}

fn dict_read_color(vm: &mut Vm, obj: &Value, name: &str) -> Option<u32> {
    dict_read_int(vm, obj, name).map(|v| v as u32)
}

fn dict_read_align(vm: &mut Vm, obj: &Value, name: &str) -> Option<i64> {
    let v = prop_get(vm, obj, name)?;
    if let Value::String(s) = &v {
        return Some(match s.as_ref() {
            "left" | "top" => -1,
            "center" | "middle" => 0,
            "right" | "bottom" => 1,
            other => other.trim().parse::<f64>().map(|f| f as i64).unwrap_or(0),
        });
    }
    Some(tjs2::ops::to_integer(&v))
}

fn resolve_bool(vm: &mut Vm, obj: &Value, name: &str, current: bool, out: &mut bool) -> bool {
    let Some(v) = prop_get(vm, obj, name) else {
        return false;
    };
    if let Value::String(s) = &v {
        if s.as_ref() == "default" {
            *out = current;
            return true;
        }
    }
    *out = tjs2::ops::to_integer(&v) != 0;
    true
}

// ---------------------------------------------------------------------------
// Layout context
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    vm: &'a mut Vm,
    this: ObjId,
    state: TextState,
}

impl<'a> Ctx<'a> {
    fn call_cb(&mut self, name: &str, args: Vec<Value>) -> Option<Value> {
        let active = self.state.owner_active;
        if !active {
            return None;
        }
        let cb = self
            .vm
            .get_prop_value(&Value::Object(self.this), name)
            .unwrap_or(Value::Void);
        if !matches!(cb, Value::Object(_)) {
            return None;
        }
        // Park the live state back into the native slot while script code
        // runs so callbacks can re-enter this object safely.
        let parked = std::mem::replace(&mut self.state, TextState::new());
        let ok = match self.vm.native_state_mut::<TextRenderSlot>(self.this) {
            Ok(slot) => {
                slot.state = Some(parked);
                true
            }
            Err(_) => {
                self.state = parked;
                false
            }
        };
        if !ok {
            return None;
        }
        let result = self.vm.call_value(cb, Some(self.this), args);
        if let Ok(slot) = self.vm.native_state_mut::<TextRenderSlot>(self.this) {
            if let Some(live) = slot.state.take() {
                self.state = live;
            }
        }
        result.ok()
    }

    fn ascent_for_size(&mut self, size: f64) -> i64 {
        let px = size.max(1.0);
        let ppem = px as i32;
        let face = self.state.state.face.clone();
        let mut ascent = (px * 0.8) as i64;
        if let Some(hh) = host_handle(self.vm) {
            let mut hb = hh.borrow_mut();
            ensure_face_loaded(&mut hb, &face);
            if let Some(lf) = pick_font(&hb, &face) {
                ascent = lf.font.ascent_height_px(ppem).max(0);
            }
        }
        ascent
    }

    fn glyph_advance(&mut self, face: &str, size: f64, ch: char) -> i64 {
        let px = size.max(1.0) as f32;
        if let Some(hh) = host_handle(self.vm) {
            let mut hb = hh.borrow_mut();
            ensure_face_loaded(&mut hb, face);
            if let Some(lf) = pick_font(&hb, face) {
                let fb = krkr_core::classes::font::default_font(&hb).map(|f| &f.font);
                let f = krkr_core::render::pick_glyph_font(&lf.font, fb, ch);
                let m = f.metrics(ch, px);
                if m.advance_width > 0.0 {
                    return m.advance_width.round() as i64;
                }
            }
        }
        px.round() as i64
    }

    fn measure_width(&mut self, text: &str, size: f64) -> f64 {
        if let Some(v) = self.call_cb(
            "onGetTextWidth",
            vec![Value::string(text), Value::Real(size)],
        ) {
            let w = tjs2::ops::to_real(&v);
            if w > 0.0 {
                return w;
            }
        }
        let face = self.state.state.face.clone();
        let mut width = 0.0f64;
        for ch in text.chars() {
            width += self.glyph_advance(&face, size, ch) as f64;
        }
        if width > 0.0 {
            width
        } else {
            size
        }
    }

    fn measure_ruby_width_at(&mut self, text: &str, size: f64) -> f64 {
        if let Some(v) = self.call_cb(
            "onGetTextWidth",
            vec![Value::string(text), Value::Real(size)],
        ) {
            let w = tjs2::ops::to_real(&v);
            if w > 0.0 {
                return w;
            }
        }
        let face = self.state.state.face.clone();
        let mut width = 0.0f64;
        for ch in text.chars() {
            width += self.glyph_advance(&face, size, ch) as f64;
        }
        if width > 0.0 {
            width
        } else {
            size
        }
    }

    fn measure_height(&mut self, text: &str, size: f64) -> f64 {
        if let Some(v) = self.call_cb(
            "onGetTextHeight",
            vec![Value::string(text), Value::Real(size)],
        ) {
            let h = tjs2::ops::to_real(&v);
            if h > 0.0 {
                return h;
            }
        }
        size
    }

    fn measure_graph(&mut self, name: &str) -> (f64, f64, bool) {
        if let Some(v) = self.call_cb("onGetGraphSize", vec![Value::string(name)]) {
            if matches!(v, Value::Object(_)) {
                let mut w = 0.0;
                let mut h = 0.0;
                if let Some(x) = dict_read_real(self.vm, &v, "width") {
                    w = x;
                }
                if let Some(x) = dict_read_real(self.vm, &v, "height") {
                    h = x;
                }
                return (w, h, true);
            }
        }
        if let Some((w, h)) =
            krkr_core::classes::layer_methods::read_image_header_size(self.vm, name)
        {
            return (w as f64, h as f64, true);
        }
        (0.0, 0.0, false)
    }

    fn eval_expression(&mut self, exp: &str) -> String {
        if let Some(v) = self.call_cb("onEval", vec![Value::string(exp)]) {
            if let Value::String(s) = &v {
                let t = s.as_ref();
                return if t.is_empty() { " ".to_string() } else { t.to_string() };
            }
            let t = tjs2::ops::to_string(&v);
            return if t.is_empty() { " ".to_string() } else { t };
        }
        String::new()
    }

    fn label_delay(&mut self, label: &str) -> f64 {
        if let Some(v) = self.call_cb("onLabel", vec![Value::string(label)]) {
            return tjs2::ops::to_real(&v);
        }
        0.0
    }

    fn reset_font_state(&mut self) {
        let st = &mut self.state;
        st.state.face = st.default.face.clone();
        st.state.bold = st.default.bold;
        st.state.italic = st.default.italic;
        st.state.fontsize = st.default.fontsize;
        st.state.bigfontsize = st.default.bigfontsize;
        st.state.smallfontsize = st.default.smallfontsize;
        st.state.rubysize = st.default.rubysize;
        st.state.rubyoffset = st.default.rubyoffset;
        st.state.color = st.default.color;
        st.state.shadow = st.default.shadow;
        st.state.shadowcolor = st.default.shadowcolor;
        st.state.shadowdiff = st.default.shadowdiff;
        st.state.edge = st.default.edge;
        st.state.edgecolor = st.default.edgecolor;
    }

    fn reset_style_state(&mut self) {
        let st = &mut self.state;
        st.state.linespacing = st.default.linespacing;
        st.state.pitch = st.default.pitch;
        st.state.linesize = st.default.linesize;
        st.state.align = st.default.align;
        st.state.valign = st.default.valign;
    }

    fn notify_font_change(&mut self) {
        let (sig, dict_fields) = {
            let st = &self.state;
            if !st.owner_active || st.in_font_notify {
                return;
            }
            let size = st.cur_font_size() as i64;
            let mut sig = String::new();
            sig.push_str(&st.state.face);
            sig.push('|');
            sig.push_str(&size.to_string());
            sig.push_str(if st.state.bold { "b1" } else { "b0" });
            sig.push_str(if st.state.italic { "i1" } else { "i0" });
            sig.push_str(if st.vertical { "v1" } else { "v0" });
            sig.push('|');
            sig.push_str(&(st.state.color as i32 as i64).to_string());
            sig.push_str(if st.state.shadow { "s1" } else { "s0" });
            sig.push_str(&(st.state.shadowcolor as i32 as i64).to_string());
            sig.push(':');
            sig.push_str(&st.state.shadowdiff.to_string());
            sig.push_str(if st.state.edge { "e1" } else { "e0" });
            sig.push_str(&(st.state.edgecolor as i32 as i64).to_string());
            if !st.font_notify_dirty && sig == st.last_font_notify {
                return;
            }
            let fields: Vec<(&'static str, Value)> = vec![
                ("face", Value::string(st.state.face.clone())),
                ("size", Value::Real(st.cur_font_size())),
                ("bold", Value::Integer(if st.state.bold { 1 } else { 0 })),
                ("italic", Value::Integer(if st.state.italic { 1 } else { 0 })),
                ("vertical", Value::Integer(if st.vertical { 1 } else { 0 })),
                ("color", Value::Integer(st.state.color as i32 as i64)),
                ("shadow", Value::Integer(if st.state.shadow { 1 } else { 0 })),
                (
                    "shadowColor",
                    Value::Integer(st.state.shadowcolor as i32 as i64),
                ),
                ("shadowDiff", Value::Integer(st.state.shadowdiff)),
                ("edge", Value::Integer(if st.state.edge { 1 } else { 0 })),
                ("edgeColor", Value::Integer(st.state.edgecolor as i32 as i64)),
            ];
            (sig, fields)
        };
        let dict = tjs2::new_dictionary(self.vm);
        for (k, v) in dict_fields {
            let _ = self.vm.set_prop_value(&dict, k, v);
        }
        self.state.in_font_notify = true;
        let res = self.call_cb("onFontChange", vec![dict]);
        self.state.in_font_notify = false;
        if res.is_some() {
            let st = &mut self.state;
            st.last_font_notify = sig;
            st.font_notify_dirty = false;
        }
    }

    // ---- character creation ----

    fn delay_for_character(&self, cw: f64) -> f64 {
        let st = &self.state;
        if st.options.ignore_delay || st.options.ignore_type {
            return 0.0;
        }
        let mut delay = st.per_char_delay * st.time_scale;
        let fs = st.cur_font_size();
        if st.options.width_time_scale > 0.0 && fs > 0.0 {
            let factor = cw / fs;
            if factor > 1.0 {
                delay *= 1.0 + st.options.width_time_scale * (factor - 1.0);
            }
        }
        delay.max(0.0)
    }

    fn add_key_wait(&mut self, _label: &str, wait: f64) {
        let st = &mut self.state;
        let pos = st.chars.len() as i64;
        let time = st.elapsed;
        st.key_waits.push(KeyWait { pos, time });
        if wait > 0.0 {
            let ts = st.time_scale;
            st.elapsed += wait * ts;
        }
    }

    fn push_ruby_to_last(&mut self, ruby_text: &str, count: i64) {
        let ruby_size;
        let (vertical, rubyoffset);
        {
            let st = &self.state;
            if st.options.ignore_ruby || ruby_text.is_empty() || count <= 0 || st.chars.is_empty() {
                return;
            }
            ruby_size = st.scaled_font_size(st.state.rubysize);
            vertical = st.vertical;
            rubyoffset = st.state.rubyoffset as f64;
        }
        let (px, py) = if vertical {
            let first_size = self.state.chars.last().map(|c| c.size).unwrap_or(0.0);
            (first_size + rubyoffset, 0.0)
        } else {
            let first_cw = self.state.chars.last().map(|c| c.cw).unwrap_or(0.0);
            let ruby_width = self.measure_ruby_width_at(ruby_text, ruby_size);
            ((first_cw - ruby_width) / 2.0, -ruby_size - rubyoffset)
        };
        let st = &mut self.state;
        if let Some(first) = st.chars.last_mut() {
            first.ruby.push(RubyPart {
                text: ruby_text.to_string(),
                x: px,
                y: py,
                size: ruby_size,
            });
        }
    }

    fn ensure_open_line(&mut self) {
        let st = &mut self.state;
        if st.open_line != NO_LINE {
            return;
        }
        let line = TextLine {
            start: st.chars.len(),
            end: st.chars.len(),
            pos: st.cursor,
            advance: 0.0,
            indent: st.indent,
            open: true,
        };
        st.lines.push(line);
        st.open_line = st.lines.len() - 1;
    }

    fn line_width(&self, line_index: usize) -> f64 {
        let st = &self.state;
        let Some(line) = st.lines.get(line_index) else {
            return 0.0;
        };
        let mut width = 0.0;
        let end = line.end.min(st.chars.len());
        for i in line.start..end {
            width += st.chars[i].cw;
            if i + 1 < line.end {
                width += st.chars[i].pitch_after;
            }
        }
        width
    }

    fn line_advance(&mut self, line_index: usize) -> f64 {
        let (glyph, spacing, linesize, cur_size) = {
            let st = &self.state;
            let Some(line) = st.lines.get(line_index) else {
                return 0.0;
            };
            let mut glyph = 0.0f64;
            let mut spacing = 0i64;
            let end = line.end.min(st.chars.len());
            for i in line.start..end {
                glyph = glyph.max(st.chars[i].size);
                spacing = spacing.max(st.chars[i].line_spacing);
            }
            (
                glyph,
                spacing,
                st.state.linesize,
                st.cur_font_size(),
            )
        };
        let mut base;
        if linesize > 0 {
            base = linesize as f64;
        } else {
            let max_size = glyph.max(cur_size);
            base = max_size.max(self.ascent_for_size(max_size) as f64);
        }
        if base <= 0.0 {
            base = cur_size;
        }
        base + spacing as f64
    }

    fn default_line_advance(&mut self) -> f64 {
        let (size, linesize, linespacing) = {
            let st = &self.state;
            (st.cur_font_size(), st.state.linesize, st.state.linespacing)
        };
        let mut base;
        if linesize > 0 {
            base = linesize as f64;
        } else {
            base = size.max(self.ascent_for_size(size) as f64);
        }
        if base <= 0.0 {
            base = size;
        }
        base + linespacing as f64
    }

    fn layout_line(&mut self, line_index: usize) {
        let advance = self.line_advance(line_index);
        let st = &mut self.state;
        if line_index >= st.lines.len() {
            return;
        }
        let (start, end) = {
            let line = &st.lines[line_index];
            (line.start, line.end.min(st.chars.len()))
        };
        if start > st.chars.len() {
            return;
        }
        let mut total = 0.0;
        for i in start..end {
            total += st.chars[i].cw;
            if i + 1 < end {
                total += st.chars[i].pitch_after;
            }
        }
        let box_left = st.box_left;
        let box_top = st.box_top;
        let box_width = st.box_width as f64;
        let box_height = st.box_height as f64;
        let align = st.state.align;
        let valign = st.state.valign;
        let vertical = st.vertical;
        let line_pos = st.lines[line_index].pos;
        let line_indent = st.lines[line_index].indent as f64;
        if !vertical {
            let mut x;
            if align == 0 {
                x = box_left + (box_width - total) / 2.0;
            } else if align == 1 {
                x = box_left + box_width - total;
            } else {
                x = box_left + line_indent;
            }
            let y = box_top + line_pos;
            for i in start..end {
                let ch = &mut st.chars[i];
                ch.x = x;
                ch.y = y;
                x += ch.cw + ch.pitch_after;
            }
        } else {
            let mut y;
            if valign == 0 {
                y = box_top + (box_height - total) / 2.0;
            } else if valign == 1 {
                y = box_top + box_height - total;
            } else {
                y = box_top + line_indent;
            }
            let right = box_left + box_width - line_pos;
            for i in start..end {
                let ch = &mut st.chars[i];
                ch.y = y;
                ch.x = right - ch.size;
                y += ch.cw + ch.pitch_after;
            }
        }
        st.lines[line_index].advance = advance;
    }

    fn layout_open_line(&mut self) {
        let open = self.state.open_line;
        if open != NO_LINE {
            self.layout_line(open);
        }
    }

    fn finish_line(&mut self) {
        let open = self.state.open_line;
        let mut advance = 0.0;
        let mut had_line = false;
        if open != NO_LINE {
            self.layout_line(open);
            let st = &mut self.state;
            st.lines[open].open = false;
            advance = st.lines[open].advance;
            had_line = true;
            st.open_line = NO_LINE;
        }
        if !had_line {
            let def_adv = self.default_line_advance();
            let st = &mut self.state;
            let blank = TextLine {
                start: st.chars.len(),
                end: st.chars.len(),
                pos: st.cursor,
                advance: def_adv,
                indent: st.indent,
                open: false,
            };
            st.lines.push(blank);
            advance = def_adv;
        }
        if advance <= 0.0 {
            advance = self.default_line_advance();
        }
        let st = &mut self.state;
        st.cursor += advance;
        st.is_beginning_of_line = true;
    }

    fn split_line(&mut self, break_index: usize) {
        let open = self.state.open_line;
        if open == NO_LINE {
            return;
        }
        let (line_start, line_end) = {
            let st = &self.state;
            (st.lines[open].start, st.lines[open].end)
        };
        if break_index <= line_start || break_index >= line_end {
            return;
        }
        {
            let st = &mut self.state;
            st.lines[open].end = break_index;
        }
        self.layout_line(open);
        let mut advance;
        {
            let st = &mut self.state;
            st.lines[open].open = false;
            advance = st.lines[open].advance;
            if advance <= 0.0 {
                advance = 0.0;
            }
        }
        if advance <= 0.0 {
            advance = self.default_line_advance();
        }
        {
            let st = &mut self.state;
            st.cursor += advance;
            st.open_line = NO_LINE;
            let indent = st.indent;
            let next = TextLine {
                start: break_index,
                end: line_end,
                pos: st.cursor,
                advance: 0.0,
                indent,
                open: true,
            };
            st.lines.push(next);
            st.open_line = st.lines.len() - 1;
        }
        let open2 = self.state.open_line;
        self.layout_line(open2);
    }

    fn char_at(&self, index: usize) -> Option<char> {
        let st = &self.state;
        st.chars.get(index).and_then(|c| c.text.chars().next())
    }

    fn char_in_set(&self, set: &str, index: usize) -> bool {
        match self.char_at(index) {
            Some(ch) => set.contains(ch),
            None => false,
        }
    }

    fn find_break_index(&self, line_index: usize) -> usize {
        let (start, end, vertical, box_w, box_h, following, leading, word_break, kinsoku_max) = {
            let st = &self.state;
            let Some(line) = st.lines.get(line_index) else {
                return 0;
            };
            (
                line.start,
                line.end,
                st.vertical,
                st.box_width,
                st.box_height,
                st.options.following.clone(),
                st.options.leading.clone(),
                st.options.word_break,
                st.options.kinsoku_max,
            )
        };
        if end <= start + 1 {
            return start;
        }
        let box_ = if vertical { box_h as f64 } else { box_w as f64 };
        let mut width = 0.0;
        let mut break_at = start + 1;
        {
            let st = &self.state;
            for i in start..end {
                let Some(ch) = st.chars.get(i) else { break };
                width += ch.cw;
                if i + 1 < end {
                    width += ch.pitch_after;
                }
                if i + 1 < end && width <= box_ {
                    break_at = i + 1;
                }
            }
        }
        if break_at >= end {
            return start;
        }
        let mut guard = 0i64;
        while break_at < end && self.char_in_set(&following, break_at) {
            break_at += 1;
            if kinsoku_max > 0 {
                guard += 1;
                if guard >= kinsoku_max {
                    break;
                }
            }
        }
        let mut guard = 0i64;
        while break_at > start + 1 && self.char_in_set(&leading, break_at.saturating_sub(1)) {
            break_at -= 1;
            if kinsoku_max > 0 {
                guard += 1;
                if guard >= kinsoku_max {
                    break;
                }
            }
        }
        if word_break != 0 && break_at > start {
            let mut space: Option<usize> = None;
            let mut i = break_at;
            while i > start {
                if let Some(ch) = self.char_at(i - 1) {
                    if ch == ' ' || ch == '\t' || ch == '\u{3000}' {
                        space = Some(i);
                        break;
                    }
                }
                i -= 1;
            }
            if let Some(sp) = space {
                if sp > start {
                    break_at = sp;
                }
            }
        }
        break_at
    }

    fn wrap_if_needed(&mut self) -> bool {
        let open = self.state.open_line;
        if open == NO_LINE {
            return false;
        }
        let box_ = {
            let st = &self.state;
            if st.vertical {
                st.box_height as f64
            } else {
                st.box_width as f64
            }
        };
        if box_ <= 0.0 {
            return false;
        }
        if self.line_width(open) <= box_ {
            return false;
        }
        let line_start = self.state.lines[open].start;
        let break_at = self.find_break_index(open);
        if break_at <= line_start || break_at >= self.state.lines[open].end {
            self.state.overflow = true;
            return false;
        }
        self.split_line(break_at);
        let mut guard = 0;
        loop {
            let open_now = self.state.open_line;
            if open_now == NO_LINE || self.line_width(open_now) <= box_ {
                break;
            }
            guard += 1;
            if guard >= 10000 {
                break;
            }
            let (start, end) = {
                let st = &self.state;
                (st.lines[open_now].start, st.lines[open_now].end)
            };
            if end <= start + 1 {
                break;
            }
            let next_break = self.find_break_index(open_now);
            if next_break <= start || next_break >= end {
                break;
            }
            self.split_line(next_break);
        }
        self.state.overflow = true;
        true
    }

    fn push_character(&mut self, ch: char) {
        let s = ch.to_string();
        let (size, vertical) = {
            let st = &self.state;
            (st.cur_font_size(), st.vertical)
        };
        let (advance, height) = if vertical {
            (self.measure_height(&s, size), self.measure_width(&s, size))
        } else {
            (self.measure_width(&s, size), self.measure_height(&s, size))
        };
        let advance = if advance <= 0.0 { size } else { advance };
        let height = if height <= 0.0 { size } else { height };
        let mut c = Character {
            vertical,
            text: s.clone(),
            cw: advance,
            size: height,
            ..Character::default()
        };
        {
            let st = &self.state;
            c.bold = st.state.bold;
            c.italic = st.state.italic;
            c.face = st.state.face.clone();
            c.color = st.state.color;
            c.shadow = st.state.shadow;
            c.shadowcolor = st.state.shadowcolor;
            c.shadowdiff = st.state.shadowdiff;
            c.edge = st.state.edge;
            c.edgecolor = st.state.edgecolor;
            c.delay = st.elapsed;
            c.time = st.elapsed;
            c.link = st.current_link;
            if st.current_link >= 0 && (st.current_link as usize) < st.link_names.len() {
                c.link_name = st.link_names[st.current_link as usize].clone();
            }
            c.pitch_after = st.state.pitch as f64;
            c.line_spacing = st.state.linespacing;
        }
        self.state.render_text.push(ch);
        self.ensure_open_line();
        let delay = self.delay_for_character(c.cw);
        {
            let st = &mut self.state;
            st.chars.push(c);
            st.elapsed += delay;
            let end = st.chars.len();
            let open = st.open_line;
            if open != NO_LINE {
                st.lines[open].end = end;
            }
        }
        self.layout_open_line();

        // pending ruby attachment
        let (has_pending, pending_count) = {
            let st = &self.state;
            (st.pending_ruby.is_some(), st.pending_ruby_count)
        };
        if has_pending && pending_count > 0 {
            let piece: String = {
                let st = &mut self.state;
                let mut piece = String::new();
                if st.pending_ruby_char_index < st.pending_ruby_chars.len() {
                    let remaining =
                        st.pending_ruby_chars.len() - st.pending_ruby_char_index;
                    let take = (remaining + pending_count as usize - 1)
                        / pending_count as usize;
                    let start = st.pending_ruby_char_index;
                    let end = (start + take).min(st.pending_ruby_chars.len());
                    for i in start..end {
                        piece.push(st.pending_ruby_chars[i]);
                    }
                    st.pending_ruby_char_index = end;
                }
                st.pending_ruby_count -= 1;
                if st.pending_ruby_count == 0 {
                    st.pending_ruby = None;
                    st.pending_ruby_chars.clear();
                    st.pending_ruby_char_index = 0;
                }
                piece
            };
            if !piece.is_empty() {
                self.push_ruby_to_last(&piece, 1);
            }
        }

        self.wrap_if_needed();

        let auto_indent = self.state.auto_indent;
        let ignore_style = self.state.options.ignore_style;
        if auto_indent > 0 && !ignore_style {
            let open = self.state.open_line;
            if open != NO_LINE {
                let (line_start, line_end, line_indent) = {
                    let st = &self.state;
                    (st.lines[open].start, st.lines[open].end, st.lines[open].indent)
                };
                let mut line_head = true;
                let begin_set = self.state.options.begin.clone();
                for i in line_start..line_end {
                    if !self.char_in_set(&begin_set, i) {
                        line_head = false;
                        break;
                    }
                }
                let lw = self.line_width(open) as i64;
                let end_set = self.state.options.end.clone();
                let st = &mut self.state;
                if line_head {
                    st.indent = line_indent + lw;
                } else if end_set.contains(s.chars().next().unwrap_or('\0')) && st.indent > 0 {
                    st.indent = 0;
                }
            }
        }
        self.state.is_beginning_of_line = false;
    }

    fn push_raw_string(&mut self, text: &str) {
        for ch in text.chars() {
            self.push_character(ch);
        }
    }

    fn push_graph_character(&mut self, name: &str) {
        let (mut width, mut height, _ok) = self.measure_graph(name);
        if width <= 0.0 {
            width = 1.0;
        }
        if height <= 0.0 {
            height = 1.0;
        }
        let mut c = Character {
            graph: true,
            text: name.to_string(),
            ..Character::default()
        };
        {
            let st = &self.state;
            c.vertical = st.vertical;
            c.bold = st.state.bold;
            c.italic = st.state.italic;
            c.face = st.state.face.clone();
            c.cw = if st.vertical { height } else { width };
            c.size = if st.vertical { width } else { height };
            c.color = st.state.color;
            c.shadow = st.state.shadow;
            c.shadowcolor = st.state.shadowcolor;
            c.shadowdiff = st.state.shadowdiff;
            c.edge = st.state.edge;
            c.edgecolor = st.state.edgecolor;
            c.delay = st.elapsed;
            c.time = st.elapsed;
            c.link = st.current_link;
            if st.current_link >= 0 && (st.current_link as usize) < st.link_names.len() {
                c.link_name = st.link_names[st.current_link as usize].clone();
            }
            c.pitch_after = st.state.pitch as f64;
            c.line_spacing = st.state.linespacing;
        }
        self.ensure_open_line();
        let delay = self.delay_for_character(c.cw);
        {
            let st = &mut self.state;
            st.chars.push(c);
            st.elapsed += delay;
            let end = st.chars.len();
            let open = st.open_line;
            if open != NO_LINE {
                st.lines[open].end = end;
            }
        }
        self.layout_open_line();
        self.wrap_if_needed();
        self.state.is_beginning_of_line = false;
    }

    // ---- parsers ----

    fn read_integer(text: &[char], i: &mut usize, fallback: i64) -> i64 {
        let mut value: i64 = 0;
        let mut negative = false;
        let mut any = false;
        while *i < text.len() {
            let c = text[*i];
            if c.is_ascii_digit() {
                value = value * 10 + (c as i64 - '0' as i64);
                any = true;
                *i += 1;
            } else if c == '-' {
                negative = !negative;
                *i += 1;
            } else if c == ';' {
                *i += 1;
                if !any {
                    return fallback;
                }
                return if negative { -value } else { value };
            } else {
                break;
            }
        }
        if !any {
            return fallback;
        }
        if negative {
            -value
        } else {
            value
        }
    }

    fn parse_ruby(&mut self, text: &[char], i: &mut usize) {
        *i += 1; // skip '['
        let mut ruby = String::new();
        let mut count: i64 = 1;
        let mut explicit_count = false;
        while *i < text.len() && text[*i] != ']' {
            let half_comma = text[*i] == ',';
            let full_comma = *i + 1 < text.len() && text[*i] == '，';
            if half_comma || full_comma {
                *i += 1;
                let start = *i;
                while *i < text.len() && text[*i] != ']' {
                    *i += 1;
                }
                count = 0;
                let mut has_digit = false;
                for &c in &text[start..*i] {
                    if c.is_ascii_digit() {
                        count = count * 10 + (c as i64 - '0' as i64);
                        has_digit = true;
                    } else if ('０'..='９').contains(&c) {
                        count = count * 10 + (c as i64 - '０' as i64);
                        has_digit = true;
                    }
                }
                if !has_digit || count <= 0 {
                    count = 1;
                }
                explicit_count = true;
                break;
            }
            ruby.push(text[*i]);
            *i += 1;
        }
        if *i < text.len() && text[*i] == ']' {
            *i += 1;
        }
        let ignore_ruby = self.state.options.ignore_ruby;
        if !ignore_ruby && !ruby.is_empty() && count > 0 {
            let chars: Vec<char> = ruby.chars().collect();
            let st = &mut self.state;
            st.pending_ruby_chars = chars;
            if explicit_count && count == 1 && st.pending_ruby_chars.len() > 1 {
                count = st.pending_ruby_chars.len() as i64;
            }
            st.pending_ruby = Some(ruby);
            st.pending_ruby_count = count;
            st.pending_ruby_char_index = 0;
        }
    }

    fn parse_color(text: &[char], i: &mut usize, color: &mut u32, specified: &mut bool) {
        *i += 1; // skip '#'
        let mut value: u32 = 0;
        *specified = false;
        while *i < text.len() && text[*i] != ';' {
            let c = text[*i];
            let digit = if c.is_ascii_digit() {
                Some(c as u32 - '0' as u32)
            } else if ('A'..='F').contains(&c) {
                Some(0x0a + c as u32 - 'A' as u32)
            } else if ('a'..='f').contains(&c) {
                Some(0x0a + c as u32 - 'a' as u32)
            } else {
                None
            };
            let Some(d) = digit else { break };
            value = (value << 4) | d;
            *specified = true;
            *i += 1;
        }
        if *i < text.len() && text[*i] == ';' {
            *i += 1;
        }
        *color = value;
    }

    fn parse_percent(&mut self, text: &[char], i: &mut usize) {
        if *i >= text.len() {
            return;
        }
        let c = text[*i];
        match c {
            'f' => {
                *i += 1;
                let ignore_face = self.state.options.ignore_face;
                if !ignore_face {
                    let mut face = String::new();
                    while *i < text.len() && text[*i] != ';' {
                        face.push(text[*i]);
                        *i += 1;
                    }
                    if *i < text.len() && text[*i] == ';' {
                        *i += 1;
                    }
                    {
                        let st = &mut self.state;
                        st.state.face = if face.is_empty() {
                            st.default.face.clone()
                        } else {
                            face
                        };
                    }
                    self.notify_font_change();
                } else {
                    while *i < text.len() && text[*i] != ';' {
                        *i += 1;
                    }
                    if *i < text.len() {
                        *i += 1;
                    }
                }
            }
            'b' | 'i' | 's' | 'e' => {
                *i += 1;
                if *i < text.len() && text[*i] == ';' {
                    *i += 1;
                    {
                        let st = &mut self.state;
                        match c {
                            'b' => st.state.bold = st.default.bold,
                            'i' => st.state.italic = st.default.italic,
                            's' => st.state.shadow = st.default.shadow,
                            _ => st.state.edge = st.default.edge,
                        }
                    }
                    self.notify_font_change();
                    return;
                }
                if *i < text.len() && text[*i] == '#' {
                    let mut color = 0u32;
                    let mut specified = false;
                    Self::parse_color(text, i, &mut color, &mut specified);
                    let st = &mut self.state;
                    if c == 's' {
                        st.state.shadowcolor = if specified { color } else { st.default.shadowcolor };
                    } else if c == 'e' {
                        st.state.edgecolor = if specified { color } else { st.default.edgecolor };
                    }
                    return;
                }
                if *i < text.len() && (text[*i] == 'd' || text[*i] == 'D') {
                    *i += 1;
                    {
                        let st = &mut self.state;
                        match c {
                            'b' => st.state.bold = st.default.bold,
                            'i' => st.state.italic = st.default.italic,
                            's' => st.state.shadow = st.default.shadow,
                            _ => st.state.edge = st.default.edge,
                        }
                    }
                    self.notify_font_change();
                    return;
                }
                let on = *i < text.len() && text[*i] == '1';
                if *i < text.len() && (text[*i] == '0' || text[*i] == '1') {
                    *i += 1;
                }
                {
                    let st = &mut self.state;
                    match c {
                        'b' => st.state.bold = on,
                        'i' => st.state.italic = on,
                        's' => st.state.shadow = on,
                        _ => st.state.edge = on,
                    }
                }
                self.notify_font_change();
            }
            'r' => {
                *i += 1;
                self.reset_font_state();
                self.notify_font_change();
            }
            'B' => {
                *i += 1;
                let ignore_size = self.state.options.ignore_size;
                if !ignore_size {
                    let st = &mut self.state;
                    st.state.fontsize = st.default.bigfontsize;
                }
                self.notify_font_change();
            }
            'S' => {
                *i += 1;
                let ignore_size = self.state.options.ignore_size;
                if !ignore_size {
                    let st = &mut self.state;
                    st.state.fontsize = st.default.smallfontsize;
                }
                self.notify_font_change();
            }
            'C' => {
                *i += 1;
                let ignore_style = self.state.options.ignore_style;
                if !ignore_style {
                    self.state.state.align = 0;
                }
            }
            'R' => {
                *i += 1;
                let ignore_style = self.state.options.ignore_style;
                if !ignore_style {
                    self.state.state.align = 1;
                }
            }
            'L' => {
                *i += 1;
                let ignore_style = self.state.options.ignore_style;
                if !ignore_style {
                    self.state.state.align = -1;
                }
            }
            'p' => {
                *i += 1;
                let ignore_style = self.state.options.ignore_style;
                if ignore_style {
                    while *i < text.len() && text[*i] != ';' {
                        *i += 1;
                    }
                    if *i < text.len() {
                        *i += 1;
                    }
                } else if *i < text.len() && text[*i] == ';' {
                    *i += 1;
                    let st = &mut self.state;
                    st.state.pitch = st.default.pitch;
                } else {
                    let fallback = self.state.default.pitch;
                    let v = Self::read_integer(text, i, fallback);
                    self.state.state.pitch = v;
                }
            }
            'n' => {
                *i += 1;
                let mut n = Self::read_integer(text, i, 1);
                if n <= 0 {
                    n = 1;
                }
                self.finish_line();
                for _ in 0..n {
                    self.finish_line();
                }
                let st = &mut self.state;
                for _ in 0..n {
                    st.render_text.push('\n');
                }
                st.is_beginning_of_line = true;
            }
            'd' => {
                *i += 1;
                if *i < text.len() && text[*i] == ';' {
                    *i += 1;
                    let st = &mut self.state;
                    st.per_char_delay = st.render_delay;
                } else {
                    let value = Self::read_integer(text, i, 100);
                    let st = &mut self.state;
                    st.per_char_delay = st.render_delay * value as f64 / 100.0;
                }
            }
            'a' => {
                *i += 1;
                let value = Self::read_integer(text, i, 0);
                self.state.per_char_delay = value as f64;
            }
            'w' => {
                *i += 1;
                if *i < text.len() && text[*i] == '$' {
                    *i += 1;
                    let mut label = String::new();
                    while *i < text.len() && text[*i] != ';' {
                        label.push(text[*i]);
                        *i += 1;
                    }
                    if *i < text.len() {
                        *i += 1;
                    }
                    let wait = self.label_delay(&label);
                    self.add_key_wait(&label, wait);
                } else {
                    let value = Self::read_integer(text, i, 100);
                    let st = &mut self.state;
                    st.elapsed += st.per_char_delay * st.time_scale * value as f64 / 100.0;
                }
            }
            't' | 'D' => {
                *i += 1;
                if *i < text.len() && text[*i] == '$' {
                    *i += 1;
                    let mut label = String::new();
                    while *i < text.len() && text[*i] != ';' {
                        label.push(text[*i]);
                        *i += 1;
                    }
                    if *i < text.len() {
                        *i += 1;
                    }
                    let wait = self.label_delay(&label);
                    self.add_key_wait(&label, wait);
                } else {
                    let value = Self::read_integer(text, i, 0);
                    self.add_key_wait("", value as f64);
                }
            }
            'l' => {
                *i += 1;
                let mut name = String::new();
                while *i < text.len() && text[*i] != ';' {
                    name.push(text[*i]);
                    *i += 1;
                }
                if *i < text.len() {
                    *i += 1;
                }
                let st = &mut self.state;
                if name.is_empty() {
                    st.current_link = -1;
                } else {
                    st.link_names.push(name);
                    st.current_link = st.link_names.len() as i64 - 1;
                }
            }
            ';' => {
                *i += 1;
                let ignore_size = self.state.options.ignore_size;
                if !ignore_size {
                    let st = &mut self.state;
                    st.state.fontsize = st.default.fontsize;
                }
                self.notify_font_change();
            }
            _ => {
                if c.is_ascii_digit() {
                    let value = Self::read_integer(text, i, 100);
                    let ignore_size = self.state.options.ignore_size;
                    if !ignore_size && value > 0 {
                        let st = &mut self.state;
                        let base = st.default.fontsize;
                        st.state.fontsize = (base as f64 * value as f64 / 100.0) as i64;
                    }
                    self.notify_font_change();
                } else {
                    while *i < text.len() && text[*i] != ';' && text[*i] != '\n' {
                        *i += 1;
                    }
                    if *i < text.len() && text[*i] == ';' {
                        *i += 1;
                    }
                }
            }
        }
    }

    fn parse_eval(&mut self, text: &[char], i: &mut usize) {
        *i += 1; // skip '$'
        let mut exp = String::new();
        while *i < text.len() && text[*i] != ';' {
            exp.push(text[*i]);
            *i += 1;
        }
        if *i < text.len() && text[*i] == ';' {
            *i += 1;
        }
        let value = self.eval_expression(&exp);
        if !value.is_empty() {
            self.push_raw_string(&value);
        }
    }

    fn parse_graph(&mut self, text: &[char], i: &mut usize) {
        *i += 1; // skip '&'
        let mut name = String::new();
        while *i < text.len() && text[*i] != ';' {
            name.push(text[*i]);
            *i += 1;
        }
        if *i < text.len() && text[*i] == ';' {
            *i += 1;
        }
        self.push_graph_character(&name);
    }

    fn render_text(&mut self, text: &str, auto_indent: i64, diff: i64, same: bool) -> bool {
        if !same {
            let st = &mut self.state;
            for c in st.chars.iter_mut() {
                c.delay = 0.0;
            }
            st.key_waits.clear();
            st.elapsed = 0.0;
        }
        {
            let st = &mut self.state;
            let ignore_delay = st.options.ignore_delay;
            st.render_delay = if ignore_delay { 0.0 } else { diff.max(0) as f64 };
            st.per_char_delay = st.render_delay;
            st.auto_indent = auto_indent;
        }
        self.notify_font_change();

        let chars: Vec<char> = text.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if c == '\\' {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                let e = chars[i];
                i += 1;
                match e {
                    'n' => {
                        self.finish_line();
                        self.state.render_text.push('\n');
                    }
                    't' => self.push_character('\t'),
                    'w' => self.push_character(' '),
                    'i' => {
                        self.state.indent = 0;
                        let auto = self.state.auto_indent;
                        let open = self.state.open_line;
                        if auto >= 0 && open != NO_LINE {
                            let line_indent = self.state.lines[open].indent;
                            let lw = self.line_width(open) as i64;
                            self.state.indent = line_indent + lw;
                        }
                    }
                    'r' => {
                        self.state.indent = 0;
                    }
                    'k' => self.add_key_wait("", 0.0),
                    'x' => {}
                    _ => self.push_character(e),
                }
                continue;
            }
            if c == '%' {
                i += 1;
                self.parse_percent(&chars, &mut i);
                continue;
            }
            if c == '[' {
                self.parse_ruby(&chars, &mut i);
                continue;
            }
            if c == '#' {
                let mut color = 0u32;
                let mut specified = false;
                Self::parse_color(&chars, &mut i, &mut color, &mut specified);
                let ignore_color = self.state.options.ignore_color;
                if !ignore_color {
                    let st = &mut self.state;
                    st.state.color = if specified { color } else { st.default.color };
                }
                continue;
            }
            if c == '&' {
                self.parse_graph(&chars, &mut i);
                continue;
            }
            if c == '$' {
                self.parse_eval(&chars, &mut i);
                continue;
            }
            if c == '\n' {
                i += 1;
                self.finish_line();
                self.state.render_text.push('\n');
                continue;
            }
            if c == '\r' {
                i += 1;
                continue;
            }
            i += 1;
            self.push_character(c);
        }
        self.finalize_layout();
        !self.state.overflow
    }

    // ---- finalization ----

    fn apply_vertical_alignment(&mut self) {
        let (lines_empty, vertical, align, valign, box_w, box_h, content) = {
            let st = &self.state;
            (st.lines.is_empty(), st.vertical, st.state.align, st.state.valign,
             st.box_width as f64, st.box_height as f64,
             st.lines.iter().map(|l| l.advance).sum::<f64>())
        };
        let st = &mut self.state;
        st.offset_x = 0.0;
        st.offset_y = 0.0;
        if lines_empty {
            return;
        }
        if !vertical {
            if valign == 0 {
                st.offset_y = (box_h - content) / 2.0;
            } else if valign == 1 {
                st.offset_y = box_h - content;
            }
        } else if align == 0 {
            st.offset_x = -(box_w - content) / 2.0;
        } else if align == -1 {
            st.offset_x = -(box_w - content);
        }
    }

    fn update_bounds(&mut self) {
        let st = &mut self.state;
        st.render_left = 0.0;
        st.render_top = 0.0;
        st.render_right = 0.0;
        st.render_bottom = 0.0;
        if st.chars.is_empty() {
            return;
        }
        let ox = st.offset_x;
        let oy = st.offset_y;
        let vertical = st.vertical;
        let (box_top, box_height) = (st.box_top, st.box_height as f64);
        let mut left = st.chars[0].x + ox;
        let mut right = left;
        let mut top = st.chars[0].y + oy;
        let mut bottom = top;
        for ch in &st.chars {
            let mut l = ch.x + ox;
            let mut r = l + if vertical { ch.size } else { ch.cw };
            let mut t = ch.y + oy;
            let mut b = t + if vertical { ch.cw } else { ch.size };
            for ruby in &ch.ruby {
                let rx = ch.x + ruby.x + ox;
                let ry = ch.y + ruby.y + oy;
                l = l.min(rx);
                r = r.max(rx + ruby.size);
                t = t.min(ry);
                b = b.max(ry + ruby.size);
            }
            left = left.min(l);
            right = right.max(r);
            top = top.min(t);
            bottom = bottom.max(b);
        }
        if !vertical {
            let mut line_bottom = box_top;
            for line in &st.lines {
                line_bottom = line_bottom.max(box_top + line.pos + line.advance);
            }
            bottom = bottom.max(line_bottom + oy);
        }
        let _ = box_height;
        st.render_left = left;
        st.render_right = right;
        st.render_top = top;
        st.render_bottom = bottom;
    }

    fn rebuild_link_rects(&mut self) {
        let st = &mut self.state;
        let n_links = st.link_names.len();
        st.link_rects = vec![Vec::new(); n_links];
        let ox = st.offset_x;
        let oy = st.offset_y;
        let vertical = st.vertical;
        let n_chars = st.chars.len();
        let make_rect = |st: &TextState, first: usize, last: usize| -> Option<(usize, LinkRect)> {
            let mut l = 0.0;
            let mut t = 0.0;
            let mut r = 0.0;
            let mut b = 0.0;
            for i in first..=last.min(n_chars.saturating_sub(1)) {
                let ch = &st.chars[i];
                let cl = ch.x + ox;
                let ct = ch.y + oy;
                let cw = if vertical { ch.size } else { ch.cw };
                let chh = if vertical { ch.cw } else { ch.size };
                if i == first {
                    l = cl;
                    t = ct;
                    r = cl + cw;
                    b = ct + chh;
                } else {
                    l = l.min(cl);
                    t = t.min(ct);
                    r = r.max(cl + cw);
                    b = b.max(ct + chh);
                }
            }
            let link = st.chars[first].link;
            if link < 0 || link as usize >= n_links {
                return None;
            }
            Some((link as usize, LinkRect { left: l, top: t, width: r - l, height: b - t }))
        };
        if st.lines.is_empty() {
            let mut i = 0usize;
            while i < n_chars {
                let link = st.chars[i].link;
                if link < 0 || link as usize >= n_links {
                    i += 1;
                    continue;
                }
                let mut j = i;
                while j + 1 < n_chars && st.chars[j + 1].link == link {
                    j += 1;
                }
                if let Some((li, rect)) = make_rect(&st, i, j) {
                    st.link_rects[li].push(rect);
                }
                i = j + 1;
            }
            return;
        }
        let line_ranges: Vec<(usize, usize)> = st
            .lines
            .iter()
            .map(|l| (l.start, l.end.min(n_chars)))
            .collect();
        for (start, end) in line_ranges {
            let mut i = start;
            while i < end {
                let link = st.chars[i].link;
                if link < 0 || link as usize >= n_links {
                    i += 1;
                    continue;
                }
                let mut j = i;
                while j + 1 < end && st.chars[j + 1].link == link {
                    j += 1;
                }
                if let Some((li, rect)) = make_rect(&st, i, j) {
                    st.link_rects[li].push(rect);
                }
                i = j + 1;
            }
        }
    }

    fn finalize_layout(&mut self) {
        self.layout_open_line();
        self.apply_vertical_alignment();
        self.update_bounds();
        self.rebuild_link_rects();
        {
            let st = &mut self.state;
            st.render_over = false;
            if !st.options.ignore_over {
                if !st.vertical {
                    if !st.options.ignore_overy
                        && st.render_bottom > st.box_top + st.box_height as f64
                    {
                        st.render_over = true;
                    }
                } else if !st.options.ignore_overx && st.render_left < st.box_left {
                    st.render_over = true;
                }
            }
            let content: f64 = st.lines.iter().map(|l| l.advance).sum();
            let total_lines = st.lines.len() as i64;
            let mut visible = 0i64;
            let step = st.state.linesize + st.state.linespacing;
            if !st.vertical && step > 0 {
                visible = (st.box_height as f64 / step as f64).floor() as i64;
            } else if st.vertical && step > 0 {
                visible = (st.box_width as f64 / step as f64).floor() as i64;
            }
            let extent = if st.vertical {
                st.box_width as f64
            } else {
                st.box_height as f64
            };
            st.max_scroll_offset = (0.0f64).max(content - extent) as i64;
            st.max_scroll_line = (total_lines - visible).max(0);
            let over = st.render_over;
            st.overflow = over;
        }
    }

    fn clear(&mut self) {
        let st = &mut self.state;
        st.chars.clear();
        st.lines.clear();
        st.open_line = NO_LINE;
        st.cursor = 0.0;
        st.indent = 0;
        st.auto_indent = 0;
        st.is_beginning_of_line = true;
        st.key_waits.clear();
        st.link_names.clear();
        st.link_rects.clear();
        st.current_link = -1;
        st.render_text.clear();
        st.elapsed = 0.0;
        st.per_char_delay = 0.0;
        st.render_delay = 0.0;
        st.render_left = 0.0;
        st.render_top = 0.0;
        st.render_right = 0.0;
        st.render_bottom = 0.0;
        st.max_scroll_offset = 0;
        st.max_scroll_line = 0;
        st.offset_x = 0.0;
        st.offset_y = 0.0;
        st.overflow = false;
        st.render_over = false;
        st.pending_ruby = None;
        st.pending_ruby_count = 0;
        st.pending_ruby_chars.clear();
        st.pending_ruby_char_index = 0;
        st.font_notify_dirty = true;
        st.state = st.default.clone();
        st.vertical = st.options.vertical;
    }
}

// ---------------------------------------------------------------------------
// Character serialization
// ---------------------------------------------------------------------------

fn serialize_character(vm: &mut Vm, ch: &Character, dx: f64, dy: f64) -> Value {
    let d = tjs2::new_dictionary(vm);
    let set = |vm: &mut Vm, d: &Value, k: &str, v: Value| {
        let _ = vm.set_prop_value(d, k, v);
    };
    set(vm, &d, "graph", Value::Integer(if ch.graph { 1 } else { 0 }));
    set(vm, &d, "vertical", Value::Integer(if ch.vertical { 1 } else { 0 }));
    set(vm, &d, "x", Value::Real(ch.x + dx));
    set(vm, &d, "y", Value::Real(ch.y + dy));
    set(vm, &d, "cw", Value::Real(ch.cw));
    set(vm, &d, "size", Value::Real(ch.size));
    set(vm, &d, "face", Value::string(ch.face.clone()));
    set(vm, &d, "color", Value::Integer(ch.color as i32 as i64));
    set(vm, &d, "bold", Value::Integer(if ch.bold { 1 } else { 0 }));
    set(vm, &d, "italic", Value::Integer(if ch.italic { 1 } else { 0 }));
    set(vm, &d, "shadow", Value::Integer(if ch.shadow { 1 } else { 0 }));
    set(vm, &d, "shadowColor", Value::Integer(ch.shadowcolor as i32 as i64));
    set(vm, &d, "shadowDiff", Value::Integer(ch.shadowdiff));
    set(vm, &d, "edge", Value::Integer(if ch.edge { 1 } else { 0 }));
    set(vm, &d, "edgeColor", Value::Integer(ch.edgecolor as i32 as i64));
    set(vm, &d, "text", Value::string(ch.text.clone()));
    set(vm, &d, "delay", Value::Real(ch.delay));
    set(vm, &d, "link", Value::Integer(ch.link));
    if ch.link >= 0 {
        set(vm, &d, "linkName", Value::string(ch.link_name.clone()));
    } else {
        set(vm, &d, "linkName", Value::Void);
    }
    if !ch.ruby.is_empty() {
        let mut items = Vec::with_capacity(ch.ruby.len());
        for r in &ch.ruby {
            let rd = tjs2::new_dictionary(vm);
            let _ = vm.set_prop_value(&rd, "x", Value::Real(r.x));
            let _ = vm.set_prop_value(&rd, "y", Value::Real(r.y));
            let _ = vm.set_prop_value(&rd, "size", Value::Real(r.size));
            let _ = vm.set_prop_value(&rd, "text", Value::string(r.text.clone()));
            let _ = vm.set_prop_value(&rd, "face", Value::string(ch.face.clone()));
            let _ = vm.set_prop_value(&rd, "vertical", Value::Integer(if ch.vertical { 1 } else { 0 }));
            let _ = vm.set_prop_value(&rd, "bold", Value::Integer(if ch.bold { 1 } else { 0 }));
            let _ = vm.set_prop_value(&rd, "italic", Value::Integer(if ch.italic { 1 } else { 0 }));
            let _ = vm.set_prop_value(&rd, "color", Value::Integer(ch.color as i32 as i64));
            let _ = vm.set_prop_value(&rd, "shadow", Value::Integer(if ch.shadow { 1 } else { 0 }));
            let _ = vm.set_prop_value(&rd, "shadowColor", Value::Integer(ch.shadowcolor as i32 as i64));
            let _ = vm.set_prop_value(&rd, "edge", Value::Integer(if ch.edge { 1 } else { 0 }));
            let _ = vm.set_prop_value(&rd, "edgeColor", Value::Integer(ch.edgecolor as i32 as i64));
            items.push(rd);
        }
        let ruby_arr = tjs2::new_array(vm, items);
        set(vm, &d, "ruby", ruby_arr);
    }
    d
}

// ---------------------------------------------------------------------------
// Native methods
// ---------------------------------------------------------------------------

macro_rules! tr_method {
    ($name:ident, |$ctx:ident, $args:ident| $body:block) => {
        fn $name(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
            let state = take_state(vm, this)?;
            // Only some expansions mutate ctx; allow unused_mut here instead
            // of letting the lint strip the shared macro's `mut`.
            #[allow(unused_mut)]
            let mut $ctx = Ctx { vm, this, state };
            // Only some expansions read args.
            #[allow(unused_variables)]
            let $args: &[Value] = args;
            let result = (|| -> Result<Value, TjsThrow> { $body })();
            let Ctx { vm, this, state } = $ctx;
            restore_state(vm, this, state);
            result
        }
    };
}

tr_method!(tr_render, |ctx, args| {
    if args.is_empty() {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let text = tjs2::ops::to_string(&args[0]);
    let auto_indent = args.get(1).map(tjs2::ops::to_integer).unwrap_or(0);
    let diff = args.get(2).map(tjs2::ops::to_integer).unwrap_or(0);
    let _all = args.get(3).map(tjs2::ops::truthy).unwrap_or(false);
    let same = args.get(4).map(tjs2::ops::truthy).unwrap_or(false);
    ctx.state.owner_active = true;
    let ret = ctx.render_text(&text, auto_indent, diff, same);
    ctx.state.owner_active = false;
    Ok(Value::Integer(if ret { 1 } else { 0 }))
});

tr_method!(tr_set_option, |ctx, args| {
    if let Some(opts) = args.first().cloned() {
        if opts.as_object().is_some() {
            apply_option_dict(ctx.vm, &mut ctx.state, &opts);
        }
    }
    Ok(Value::Void)
});

tr_method!(tr_set_default, |ctx, args| {
    if let Some(opts) = args.first().cloned() {
        if opts.as_object().is_some() {
            apply_default_dict(ctx.vm, &mut ctx.state, &opts);
        }
    }
    Ok(Value::Void)
});

tr_method!(tr_set_font, |ctx, args| {
    if let Some(opts) = args.first().cloned() {
        if opts.as_object().is_some() {
            apply_font_dict(&mut ctx, &opts);
        }
    }
    Ok(Value::Void)
});

tr_method!(tr_set_style, |ctx, args| {
    if let Some(opts) = args.first().cloned() {
        if opts.as_object().is_some() {
            apply_style_dict(ctx.vm, &mut ctx.state, &opts);
        }
    }
    Ok(Value::Void)
});

tr_method!(tr_set_render_size, |ctx, args| {
    let w = args.first().map(tjs2::ops::to_real).unwrap_or(0.0);
    let h = args.get(1).map(tjs2::ops::to_real).unwrap_or(0.0);
    {
        let st = &mut ctx.state;
        st.box_width = (w as i64).max(0);
        st.box_height = (h as i64).max(0);
    }
    ctx.clear();
    Ok(Value::Void)
});

tr_method!(tr_clear, |ctx, args| {
    ctx.clear();
    Ok(Value::Void)
});

tr_method!(tr_reset_font, |ctx, args| {
    ctx.reset_font_state();
    ctx.notify_font_change();
    Ok(Value::Void)
});

tr_method!(tr_reset_style, |ctx, args| {
    ctx.reset_style_state();
    Ok(Value::Void)
});

tr_method!(tr_newline, |ctx, args| {
    ctx.finish_line();
    ctx.state.render_text.push('\n');
    Ok(Value::Void)
});

tr_method!(tr_done, |ctx, args| {
    ctx.finalize_layout();
    Ok(Value::Void)
});

tr_method!(tr_contains, |_ctx, args| {
    let x = args.first().map(tjs2::ops::to_real).unwrap_or(0.0);
    let y = args.get(1).map(tjs2::ops::to_real).unwrap_or(0.0);
    let st = &_ctx.state;
    if st.chars.is_empty() {
        return Ok(Value::bool(false));
    }
    Ok(Value::bool(
        x >= st.render_left && x <= st.render_right && y >= st.render_top && y <= st.render_bottom,
    ))
});

tr_method!(tr_calc_line_offset, |_ctx, args| {
    let line = args.first().map(tjs2::ops::to_integer).unwrap_or(0);
    let st = &_ctx.state;
    if line < 0 {
        return Ok(Value::Real(0.0));
    }
    if line as usize >= st.lines.len() {
        return Ok(Value::Real(st.render_bottom));
    }
    Ok(Value::Real(
        st.lines[line as usize].pos + if st.vertical { -st.offset_x } else { st.offset_y },
    ))
});

tr_method!(tr_calc_show_count, |_ctx, args| {
    let elapsed = args.first().map(tjs2::ops::to_real).unwrap_or(0.0);
    let st = &_ctx.state;
    let mut count = 0i64;
    for ch in &st.chars {
        if ch.delay <= elapsed {
            count += 1;
        } else {
            break;
        }
    }
    Ok(Value::Integer(count))
});

tr_method!(tr_get_key_wait, |ctx, args| {
    let items: Vec<(i64, f64)> = {
        let st = &ctx.state;
        st.key_waits.iter().map(|k| (k.pos, k.time)).collect()
    };
    let mut out = Vec::with_capacity(items.len());
    for (pos, time) in items {
        let d = tjs2::new_dictionary(ctx.vm);
        let _ = ctx.vm.set_prop_value(&d, "pos", Value::Integer(pos));
        let _ = ctx.vm.set_prop_value(&d, "time", Value::Real(time));
        out.push(d);
    }
    Ok(tjs2::new_array(ctx.vm, out))
});

tr_method!(tr_get_characters, |ctx, args| {
    let mut start = args.first().map(tjs2::ops::to_integer).unwrap_or(0);
    let end = args.get(1).map(tjs2::ops::to_integer).unwrap_or(0);
    let (count, ox, oy) = {
        let st = &ctx.state;
        (st.chars.len() as i64, st.offset_x, st.offset_y)
    };
    if start < 0 {
        start = 0;
    }
    if start >= count {
        return Ok(tjs2::new_array(ctx.vm, Vec::new()));
    }
    let stop;
    if start == 0 && end == 0 {
        stop = count;
    } else {
        let mut length = end;
        if length <= 0 {
            length = count - start;
        }
        stop = count.min(start + length);
    }
    let chars: Vec<Character> = {
        let st = &ctx.state;
        st.chars[start as usize..stop as usize].to_vec()
    };
    let mut out = Vec::with_capacity(chars.len());
    for ch in &chars {
        out.push(serialize_character(ctx.vm, ch, ox, oy));
    }
    Ok(tjs2::new_array(ctx.vm, out))
});

tr_method!(tr_get_link_names, |ctx, args| {
    let names: Vec<String> = ctx.state.link_names.clone();
    let items = names.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(ctx.vm, items))
});

fn link_rects_value(vm: &mut Vm, st: &TextState, index: i64) -> Value {
    let mut out = Vec::new();
    if index >= 0 && (index as usize) < st.link_rects.len() {
        for r in &st.link_rects[index as usize] {
            let d = tjs2::new_dictionary(vm);
            let _ = vm.set_prop_value(&d, "left", Value::Real(r.left));
            let _ = vm.set_prop_value(&d, "top", Value::Real(r.top));
            let _ = vm.set_prop_value(&d, "width", Value::Real(r.width));
            let _ = vm.set_prop_value(&d, "height", Value::Real(r.height));
            out.push(d);
        }
    }
    tjs2::new_array(vm, out)
}

tr_method!(tr_get_link_rects, |ctx, args| {
    let index = args.first().map(tjs2::ops::to_integer).unwrap_or(0);
    let st = &ctx.state;
    Ok(link_rects_value(ctx.vm, &st, index))
});

tr_method!(tr_get_link_characters, |ctx, args| {
    let index = args.first().map(tjs2::ops::to_integer).unwrap_or(0);
    let (chars, ox, oy) = {
        let st = &ctx.state;
        let list: Vec<Character> = st
            .chars
            .iter()
            .filter(|c| c.link == index)
            .cloned()
            .collect();
        (list, st.offset_x, st.offset_y)
    };
    let mut out = Vec::with_capacity(chars.len());
    for ch in &chars {
        out.push(serialize_character(ctx.vm, ch, ox, oy));
    }
    Ok(tjs2::new_array(ctx.vm, out))
});

tr_method!(tr_is_link_contains, |ctx, args| {
    let index = args.first().map(tjs2::ops::to_integer).unwrap_or(0);
    let x = args.get(1).map(tjs2::ops::to_real).unwrap_or(0.0);
    let y = args.get(2).map(tjs2::ops::to_real).unwrap_or(0.0);
    let st = &ctx.state;
    if index < 0 || index as usize >= st.link_rects.len() {
        return Ok(Value::bool(false));
    }
    for r in &st.link_rects[index as usize] {
        if x >= r.left && x <= r.left + r.width && y >= r.top && y <= r.top + r.height {
            return Ok(Value::bool(true));
        }
    }
    Ok(Value::bool(false))
});

tr_method!(tr_get_link_of_position, |ctx, args| {
    let x = args.first().map(tjs2::ops::to_real).unwrap_or(0.0);
    let y = args.get(1).map(tjs2::ops::to_real).unwrap_or(0.0);
    let st = &ctx.state;
    for (i, rects) in st.link_rects.iter().enumerate() {
        for r in rects {
            if x >= r.left && x <= r.left + r.width && y >= r.top && y <= r.top + r.height {
                return Ok(Value::Integer(i as i64));
            }
        }
    }
    Ok(Value::Integer(-1))
});

// ---------------------------------------------------------------------------
// Dict application
// ---------------------------------------------------------------------------

fn apply_default_dict(vm: &mut Vm, state: &mut TextState, dict: &Value) {
    let st = state;
    if dict_read_string(vm, dict, "face", &mut st.default.face) {}
    dict_read_bool(vm, dict, "bold", &mut st.default.bold);
    dict_read_bool(vm, dict, "italic", &mut st.default.italic);
    if let Some(v) = dict_read_int(vm, dict, "fontsize") {
        st.default.fontsize = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "bigfontsize") {
        st.default.bigfontsize = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "smallfontsize") {
        st.default.smallfontsize = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "rubysize") {
        st.default.rubysize = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "rubyoffset") {
        st.default.rubyoffset = v;
    }
    if let Some(v) = dict_read_color(vm, dict, "color") {
        st.default.color = v;
    }
    dict_read_bool(vm, dict, "shadow", &mut st.default.shadow);
    if let Some(v) = dict_read_color(vm, dict, "shadowcolor") {
        st.default.shadowcolor = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "shadowdiff") {
        st.default.shadowdiff = v;
    }
    dict_read_bool(vm, dict, "edge", &mut st.default.edge);
    if let Some(v) = dict_read_color(vm, dict, "edgecolor") {
        st.default.edgecolor = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "linespacing") {
        st.default.linespacing = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "pitch") {
        st.default.pitch = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "linesize") {
        st.default.linesize = v;
    }
    if let Some(v) = dict_read_align(vm, dict, "align") {
        st.default.align = v;
    }
    if let Some(v) = dict_read_align(vm, dict, "valign") {
        st.default.valign = v;
    }
}

fn apply_font_dict(ctx: &mut Ctx, dict: &Value) {
    {
        let vm = &mut *ctx.vm;
        let st = &mut ctx.state;
        let mut face = String::new();
        let has_face = dict_read_string(vm, dict, "face", &mut face);
        if has_face && !st.options.ignore_face {
            if face.is_empty() || face == "default" {
                st.state.face = st.default.face.clone();
            } else {
                st.state.face = face;
            }
        }
        let cur_bold = st.default.bold;
        resolve_bool(vm, dict, "bold", cur_bold, &mut st.state.bold);
        let cur_italic = st.default.italic;
        resolve_bool(vm, dict, "italic", cur_italic, &mut st.state.italic);
        let cur_shadow = st.default.shadow;
        resolve_bool(vm, dict, "shadow", cur_shadow, &mut st.state.shadow);
        let cur_edge = st.default.edge;
        resolve_bool(vm, dict, "edge", cur_edge, &mut st.state.edge);
        if !st.options.ignore_size {
            if let Some(v) = prop_get(vm, dict, "size") {
                let size;
                match &v {
                    Value::String(s) => {
                        let s = s.as_ref();
                        if s.is_empty() || s == "default" {
                            size = st.default.fontsize;
                        } else if s == "big" {
                            size = st.default.bigfontsize;
                        } else if s == "small" {
                            size = st.default.smallfontsize;
                        } else if let Some(rest) = s.strip_prefix('x') {
                            size = (st.default.fontsize as f64
                                * rest.trim().parse::<f64>().unwrap_or(0.0))
                                as i64;
                        } else {
                            size = s.trim().parse::<f64>().unwrap_or(0.0) as i64;
                        }
                    }
                    _ => {
                        size = tjs2::ops::to_integer(&v);
                    }
                }
                if size > 0 {
                    st.state.fontsize = size;
                }
            } else if let Some(size) = dict_read_int(vm, dict, "fontsize") {
                if size > 0 {
                    st.state.fontsize = size;
                }
            }
        }
        if !st.options.ignore_color {
            if let Some(color) = dict_read_color(vm, dict, "color") {
                st.state.color = color;
            }
        }
        if !st.options.ignore_ruby {
            if let Some(v) = dict_read_int(vm, dict, "rubysize") {
                st.state.rubysize = v;
            }
            if let Some(v) = dict_read_int(vm, dict, "rubyoffset") {
                st.state.rubyoffset = v;
            }
        }
        if let Some(color) = dict_read_color(vm, dict, "shadowcolor") {
            st.state.shadowcolor = color;
        }
        if let Some(color) = dict_read_color(vm, dict, "edgecolor") {
            st.state.edgecolor = color;
        }
        if let Some(v) = dict_read_int(vm, dict, "shadowdiff") {
            st.state.shadowdiff = v;
        }
    }
    ctx.notify_font_change();
}

fn apply_style_dict(vm: &mut Vm, state: &mut TextState, dict: &Value) {
    let st = state;
    if let Some(v) = dict_read_int(vm, dict, "linespacing") {
        st.state.linespacing = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "pitch") {
        st.state.pitch = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "linesize") {
        st.state.linesize = v;
    }
    if let Some(v) = dict_read_align(vm, dict, "align") {
        st.state.align = v;
    }
    if let Some(v) = dict_read_align(vm, dict, "valign") {
        st.state.valign = v;
    }
}

fn apply_option_dict(vm: &mut Vm, state: &mut TextState, dict: &Value) {
    let st = state;
    dict_read_string(vm, dict, "following", &mut st.options.following);
    dict_read_string(vm, dict, "leading", &mut st.options.leading);
    dict_read_string(vm, dict, "begin", &mut st.options.begin);
    dict_read_string(vm, dict, "end", &mut st.options.end);
    let mut vertical = st.options.vertical;
    if dict_read_bool(vm, dict, "vertical", &mut vertical) {
        st.options.vertical = vertical;
        st.vertical = vertical;
    }
    if let Some(v) = dict_read_int(vm, dict, "kinsoku_max") {
        st.options.kinsoku_max = v;
    }
    if let Some(v) = dict_read_int(vm, dict, "word_break") {
        st.options.word_break = v;
    }
    if let Some(v) = dict_read_real(vm, dict, "width_time_scale") {
        st.options.width_time_scale = v;
    }
    dict_read_bool(vm, dict, "ignore_color", &mut st.options.ignore_color);
    dict_read_bool(vm, dict, "ignore_size", &mut st.options.ignore_size);
    dict_read_bool(vm, dict, "ignore_delay", &mut st.options.ignore_delay);
    dict_read_bool(vm, dict, "ignore_over", &mut st.options.ignore_over);
    dict_read_bool(vm, dict, "ignore_overy", &mut st.options.ignore_overy);
    dict_read_bool(vm, dict, "ignore_overx", &mut st.options.ignore_overx);
    dict_read_bool(vm, dict, "ignore_ruby", &mut st.options.ignore_ruby);
    dict_read_bool(vm, dict, "ignore_type", &mut st.options.ignore_type);
    dict_read_bool(vm, dict, "ignore_face", &mut st.options.ignore_face);
    dict_read_bool(vm, dict, "ignore_style", &mut st.options.ignore_style);
    dict_read_bool(vm, dict, "ignore_xr", &mut st.options.ignore_xr);
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

macro_rules! tr_prop_get {
    ($name:ident, |$s:ident| $e:expr) => {
        fn $name(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            let slot = vm.native_state_mut::<TextRenderSlot>(this)?;
            let state = slot
                .state
                .as_ref()
                .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))?;
            let $s: &TextState = state;
            Ok($e)
        }
    };
}

macro_rules! prop_set_int {
    ($name:ident, |$s:ident, $v:ident| $body:block) => {
        fn $name(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let slot = vm.native_state_mut::<TextRenderSlot>(this)?;
            let state = slot
                .state
                .as_mut()
                .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))?;
            let $s: &mut TextState = state;
            let $v: i64 = tjs2::ops::to_integer(&val);
            $body
            Ok(())
        }
    };
}

macro_rules! prop_set_real {
    ($name:ident, |$s:ident, $v:ident| $body:block) => {
        fn $name(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let slot = vm.native_state_mut::<TextRenderSlot>(this)?;
            let state = slot
                .state
                .as_mut()
                .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))?;
            let $s: &mut TextState = state;
            let $v: f64 = tjs2::ops::to_real(&val);
            $body
            Ok(())
        }
    };
}

macro_rules! prop_set_string {
    ($name:ident, |$s:ident, $v:ident| $body:block) => {
        fn $name(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let slot = vm.native_state_mut::<TextRenderSlot>(this)?;
            let state = slot
                .state
                .as_mut()
                .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))?;
            let $s: &mut TextState = state;
            let $v: String = tjs2::ops::to_string(&val);
            $body
            Ok(())
        }
    };
}

tr_prop_get!(p_get_vertical, |s| Value::bool(s.vertical));
fn p_set_vertical(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::truthy(&val);
    let slot = vm.native_state_mut::<TextRenderSlot>(this)?;
    let st = slot
        .state
        .as_mut()
        .ok_or_else(|| TjsThrow::error("TextRenderBase is already in use"))?;
    st.vertical = v;
    st.options.vertical = v;
    Ok(())
}
tr_prop_get!(p_get_time_scale, |s| Value::Real(s.time_scale));
prop_set_real!(p_set_time_scale, |s, v| { s.time_scale = v; });
tr_prop_get!(p_get_font_scale, |s| Value::Real(s.font_scale));
prop_set_real!(p_set_font_scale, |s, v| { s.font_scale = v; });

tr_prop_get!(p_get_render_over, |s| Value::bool(s.render_over));
tr_prop_get!(p_get_render_lines, |s| Value::Integer(s.lines.len() as i64));
tr_prop_get!(p_get_render_count, |s| Value::Integer(s.chars.len() as i64));
tr_prop_get!(p_get_render_delay, |s| Value::Real(s.render_delay));
tr_prop_get!(p_get_render_left, |s| Value::Real(s.render_left));
tr_prop_get!(p_get_render_top, |s| Value::Real(s.render_top));
tr_prop_get!(p_get_render_right, |s| Value::Real(s.render_right));
tr_prop_get!(p_get_render_bottom, |s| Value::Real(s.render_bottom));
tr_prop_get!(p_get_render_text, |s| Value::string(s.render_text.clone()));
tr_prop_get!(p_get_max_scroll_offset, |s| Value::Integer(s.max_scroll_offset));
tr_prop_get!(p_get_max_scroll_line, |s| Value::Integer(s.max_scroll_line));

tr_prop_get!(p_get_default_face, |s| Value::string(s.default.face.clone()));
prop_set_string!(p_set_default_face, |s, v| { s.default.face = v; });
tr_prop_get!(p_get_default_font_size, |s| Value::Integer(s.default.fontsize));
prop_set_int!(p_set_default_font_size, |s, v| { s.default.fontsize = v; });
tr_prop_get!(p_get_default_big_font_size, |s| Value::Integer(s.default.bigfontsize));
prop_set_int!(p_set_default_big_font_size, |s, v| { s.default.bigfontsize = v; });
tr_prop_get!(p_get_default_small_font_size, |s| Value::Integer(s.default.smallfontsize));
prop_set_int!(p_set_default_small_font_size, |s, v| { s.default.smallfontsize = v; });
tr_prop_get!(p_get_default_line_size, |s| Value::Integer(s.default.linesize));
prop_set_int!(p_set_default_line_size, |s, v| { s.default.linesize = v; });
tr_prop_get!(p_get_default_line_spacing, |s| Value::Integer(s.default.linespacing));
prop_set_int!(p_set_default_line_spacing, |s, v| { s.default.linespacing = v; });
tr_prop_get!(p_get_default_pitch, |s| Value::Integer(s.default.pitch));
prop_set_int!(p_set_default_pitch, |s, v| { s.default.pitch = v; });
tr_prop_get!(p_get_default_align, |s| Value::Integer(s.default.align));
prop_set_int!(p_set_default_align, |s, v| { s.default.align = v; });
tr_prop_get!(p_get_default_valign, |s| Value::Integer(s.default.valign));
prop_set_int!(p_set_default_valign, |s, v| { s.default.valign = v; });
tr_prop_get!(p_get_default_ruby_size, |s| Value::Integer(s.default.rubysize));
prop_set_int!(p_set_default_ruby_size, |s, v| { s.default.rubysize = v; });
tr_prop_get!(p_get_default_ruby_offset, |s| Value::Integer(s.default.rubyoffset));
prop_set_int!(p_set_default_ruby_offset, |s, v| { s.default.rubyoffset = v; });
tr_prop_get!(p_get_default_ch_color, |s| Value::Integer(s.default.color as i32 as i64));
prop_set_int!(p_set_default_ch_color, |s, v| { s.default.color = v as u32; });
tr_prop_get!(p_get_default_shadow, |s| Value::bool(s.default.shadow));
prop_set_int!(p_set_default_shadow, |s, v| { s.default.shadow = v != 0; });
tr_prop_get!(p_get_default_shadow_color, |s| Value::Integer(s.default.shadowcolor as i32 as i64));
prop_set_int!(p_set_default_shadow_color, |s, v| { s.default.shadowcolor = v as u32; });
tr_prop_get!(p_get_default_shadow_diff, |s| Value::Integer(s.default.shadowdiff));
prop_set_int!(p_set_default_shadow_diff, |s, v| { s.default.shadowdiff = v; });
tr_prop_get!(p_get_default_edge, |s| Value::bool(s.default.edge));
prop_set_int!(p_set_default_edge, |s, v| { s.default.edge = v != 0; });
tr_prop_get!(p_get_default_edge_color, |s| Value::Integer(s.default.edgecolor as i32 as i64));
prop_set_int!(p_set_default_edge_color, |s, v| { s.default.edgecolor = v as u32; });
tr_prop_get!(p_get_default_bold, |s| Value::bool(s.default.bold));
prop_set_int!(p_set_default_bold, |s, v| { s.default.bold = v != 0; });
tr_prop_get!(p_get_default_italic, |s| Value::bool(s.default.italic));
prop_set_int!(p_set_default_italic, |s, v| { s.default.italic = v != 0; });

native_class! {
    class TextRenderBaseClass: TEXTRENDERBASE_CLASS {
        name: "TextRenderBase";
        state: TextRenderSlot;
        construct: tr_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "render" => tr_render),
            (method "setOption" => tr_set_option),
            (method "setDefault" => tr_set_default),
            (method "setRenderSize" => tr_set_render_size),
            (method "clear" => tr_clear),
            (method "resetFont" => tr_reset_font),
            (method "resetStyle" => tr_reset_style),
            (method "setFont" => tr_set_font),
            (method "setStyle" => tr_set_style),
            (method "newline" => tr_newline),
            (method "done" => tr_done),
            (method "contains" => tr_contains),
            (method "getKeyWait" => tr_get_key_wait),
            (method "calcLineOffset" => tr_calc_line_offset),
            (method "calcShowCount" => tr_calc_show_count),
            (method "getCharacters" => tr_get_characters),
            (method "getLinkNames" => tr_get_link_names),
            (method "getLinkRects" => tr_get_link_rects),
            (method "getLinkCharacters" => tr_get_link_characters),
            (method "isLinkContains" => tr_is_link_contains),
            (method "getLinkOfPosition" => tr_get_link_of_position),
            (getter "vertical" => p_get_vertical),
            (setter "vertical" => p_set_vertical),
            (getter "timeScale" => p_get_time_scale),
            (setter "timeScale" => p_set_time_scale),
            (getter "fontScale" => p_get_font_scale),
            (setter "fontScale" => p_set_font_scale),
            (getter "renderOver" => p_get_render_over),
            (getter "renderLines" => p_get_render_lines),
            (getter "renderCount" => p_get_render_count),
            (getter "renderDelay" => p_get_render_delay),
            (getter "renderLeft" => p_get_render_left),
            (getter "renderTop" => p_get_render_top),
            (getter "renderRight" => p_get_render_right),
            (getter "renderBottom" => p_get_render_bottom),
            (getter "renderText" => p_get_render_text),
            (getter "maxScrollOffset" => p_get_max_scroll_offset),
            (getter "maxScrollLine" => p_get_max_scroll_line),
            (getter "defaultFace" => p_get_default_face),
            (setter "defaultFace" => p_set_default_face),
            (getter "defaultFontSize" => p_get_default_font_size),
            (setter "defaultFontSize" => p_set_default_font_size),
            (getter "defaultBigFontSize" => p_get_default_big_font_size),
            (setter "defaultBigFontSize" => p_set_default_big_font_size),
            (getter "defaultSmallFontSize" => p_get_default_small_font_size),
            (setter "defaultSmallFontSize" => p_set_default_small_font_size),
            (getter "defaultLineSize" => p_get_default_line_size),
            (setter "defaultLineSize" => p_set_default_line_size),
            (getter "defaultLineSpacing" => p_get_default_line_spacing),
            (setter "defaultLineSpacing" => p_set_default_line_spacing),
            (getter "defaultPitch" => p_get_default_pitch),
            (setter "defaultPitch" => p_set_default_pitch),
            (getter "defaultAlign" => p_get_default_align),
            (setter "defaultAlign" => p_set_default_align),
            (getter "defaultValign" => p_get_default_valign),
            (setter "defaultValign" => p_set_default_valign),
            (getter "defaultRubySize" => p_get_default_ruby_size),
            (setter "defaultRubySize" => p_set_default_ruby_size),
            (getter "defaultRubyOffset" => p_get_default_ruby_offset),
            (setter "defaultRubyOffset" => p_set_default_ruby_offset),
            (getter "defaultChColor" => p_get_default_ch_color),
            (setter "defaultChColor" => p_set_default_ch_color),
            (getter "defaultShadow" => p_get_default_shadow),
            (setter "defaultShadow" => p_set_default_shadow),
            (getter "defaultShadowColor" => p_get_default_shadow_color),
            (setter "defaultShadowColor" => p_set_default_shadow_color),
            (getter "defaultShadowDiff" => p_get_default_shadow_diff),
            (setter "defaultShadowDiff" => p_set_default_shadow_diff),
            (getter "defaultEdge" => p_get_default_edge),
            (setter "defaultEdge" => p_set_default_edge),
            (getter "defaultEdgeColor" => p_get_default_edge_color),
            (setter "defaultEdgeColor" => p_set_default_edge_color),
            (getter "defaultBold" => p_get_default_bold),
            (setter "defaultBold" => p_set_default_bold),
            (getter "defaultItalic" => p_get_default_italic),
            (setter "defaultItalic" => p_set_default_italic),
        }
    }
}

fn register_textrender(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&TEXTRENDERBASE_CLASS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "textrender.dll",
    register: register_textrender,
    unregister: None,
};
