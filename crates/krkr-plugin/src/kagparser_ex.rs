//! Standalone `KAGParserEx` class — independent Rust port of
//! `engine/krkr/src/plugins/KAGParserEx/KAGParserEx.hpp/.cpp`.
//!
//! KAGParserEx keeps its own parser state, argument-value / param-macro
//! tables and `[emb escape=...]` handling; it never shares state or parsing
//! paths with the built-in `KAGParser` implementation.

use std::collections::HashMap;

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use krkr_core::main::host::{arg, host_handle};
use krkr_core::main::{PluginContext, PluginDef};

const TKDL_SIMPLE: i64 = 1;
const TKDL_VERBOSE: i64 = 2;

fn syntax_error() -> TjsThrow {
    TjsThrow::error(
        "Syntax error.'[' match to ']', \" match to \", 'macro' march to 'endmacro'. Notice space and newline.",
    )
}

#[derive(Clone)]
struct CallFrame {
    storage: String,
    label: String,
    offset: i64,
    org_line_str: Vec<u8>,
    line_buffer: Vec<u8>,
    pos: i64,
    line_buffer_using: bool,
    macro_arg_stack_base: usize,
    macro_arg_stack_depth: usize,
    exclude_level_stack: Vec<i64>,
    exclude_level: i64,
    if_level_executed_stack: Vec<bool>,
    if_level: i64,
}

#[derive(Clone, Copy)]
struct MacroArg {
    dic: ObjId,
    names: ObjId,
}

impl tjs2::NativeState for KagParserSlot {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(st) = &self.state {
            if let Some(id) = st.owner {
                out.push(id);
            }
            if let Some(id) = st.dic_obj {
                out.push(id);
            }
            if let Some(id) = st.arg_names {
                out.push(id);
            }
            if let Some(id) = st.macros {
                out.push(id);
            }
            if let Some(id) = st.param_macros {
                out.push(id);
            }
            if let Some(id) = st.attrib_name_macros {
                out.push(id);
            }
            for arg in &st.macro_args {
                out.push(arg.dic);
                out.push(arg.names);
            }
            if let Value::Object(id) = &st.value_variant {
                out.push(*id);
            }
        }
    }
}

#[derive(Clone)]
struct KagState {
    owner: Option<ObjId>,
    dic_obj: Option<ObjId>,
    arg_names: Option<ObjId>,
    macros: Option<ObjId>,
    param_macros: Option<ObjId>,
    attrib_name_macros: Option<ObjId>,
    macro_args: Vec<MacroArg>,
    macro_arg_stack_depth: usize,
    macro_arg_stack_base: usize,
    call_stack: Vec<CallFrame>,
    lines: Vec<Vec<u8>>,
    label_aliases: Vec<String>,
    label_cache: HashMap<String, (usize, i64)>,
    label_cached: bool,
    storage_name: String,
    storage_short_name: String,
    cur_line: usize,
    cur_pos: usize,
    cur_line_str: Vec<u8>,
    line_buffer: Vec<u8>,
    line_buffer_using: bool,
    cur_label: String,
    cur_page: String,
    tag_line: i64,
    debug_level: i64,
    process_special_tags: bool,
    ignore_cr: bool,
    recording_macro: bool,
    recording_macro_str: String,
    recording_macro_name: String,
    value_variant: Value,
    exclude_level: i64,
    if_level: i64,
    exclude_level_stack: Vec<i64>,
    if_level_executed_stack: Vec<bool>,
    interrupted: bool,
    multi_line_tag_enabled: bool,
    exb_mode: bool,
}

impl Default for KagState {
    fn default() -> Self {
        KagState {
            owner: None,
            dic_obj: None,
            arg_names: None,
            macros: None,
            param_macros: None,
            attrib_name_macros: None,
            macro_args: Vec::new(),
            macro_arg_stack_depth: 0,
            macro_arg_stack_base: 0,
            call_stack: Vec::new(),
            lines: Vec::new(),
            label_aliases: Vec::new(),
            label_cache: HashMap::new(),
            label_cached: false,
            storage_name: String::new(),
            storage_short_name: String::new(),
            cur_line: 0,
            cur_pos: 0,
            cur_line_str: Vec::new(),
            line_buffer: Vec::new(),
            line_buffer_using: false,
            cur_label: String::new(),
            cur_page: String::new(),
            tag_line: 0,
            debug_level: TKDL_SIMPLE,
            process_special_tags: true,
            ignore_cr: false,
            recording_macro: false,
            recording_macro_str: String::new(),
            recording_macro_name: String::new(),
            value_variant: Value::Void,
            exclude_level: -1,
            if_level: 0,
            exclude_level_stack: Vec::new(),
            if_level_executed_stack: Vec::new(),
            interrupted: false,
            multi_line_tag_enabled: false,
            exb_mode: false,
        }
    }
}

/// `NativeStore` payload: `Some` while idle, `None` while the state is
/// temporarily moved out around a re-entrant script callback.
pub struct KagParserSlot {
    pub state: Option<KagState>,
}

impl Default for KagParserSlot {
    fn default() -> Self {
        KagParserSlot {
            state: Some(KagState::default()),
        }
    }
}


fn make_kag_parser_state_default() -> Box<dyn tjs2::NativeState> {
    Box::new(KagParserSlot::default())
}

fn new_dict(vm: &mut Vm) -> ObjId {
    tjs2::new_dictionary(vm).as_object().unwrap_or_else(|| vm.alloc_obj(tjs2::ScriptObject::plain()))
}

fn dget(vm: &mut Vm, obj: ObjId, name: &str) -> Value {
    vm.get_prop_value(&Value::Object(obj), name)
        .unwrap_or(Value::Void)
}

fn dset(vm: &mut Vm, obj: ObjId, name: &str, val: Value) {
    let _ = vm.set_prop_value(&Value::Object(obj), name, val);
}

fn new_arg_array(vm: &mut Vm) -> ObjId {
    tjs2::new_array(vm, Vec::new())
        .as_object()
        .unwrap_or_else(|| vm.alloc_obj(tjs2::ScriptObject::plain()))
}

fn array_count(vm: &mut Vm, arr: ObjId) -> i64 {
    tjs2::ops::to_integer(&dget(vm, arr, "count"))
}

fn array_clear(vm: &mut Vm, arr: ObjId) {
    let _ = vm.set_property(arr, "count", Value::Integer(0));
}

fn array_push(vm: &mut Vm, arr: ObjId, val: Value) {
    let idx = array_count(vm, arr);
    let _ = vm.set_index(&Value::Object(arr), &Value::Integer(idx), val);
}

fn array_copy_items(vm: &mut Vm, dst: ObjId, src: ObjId) {
    array_clear(vm, dst);
    let count = array_count(vm, src);
    for i in 0..count {
        if let Ok(v) = vm.get_index(&Value::Object(src), &Value::Integer(i)) {
            array_push(vm, dst, v);
        }
    }
}

/// tTJSVariant::operator bool() semantics (strings convert via AsInteger).
fn variant_bool(v: &Value) -> bool {
    match v {
        Value::Void | Value::Null => false,
        Value::Integer(i) => *i != 0,
        Value::Real(r) => *r != 0.0 && !r.is_nan(),
        Value::String(_) => tjs2::ops::to_integer(v) != 0,
        Value::Octet(b) => !b.is_empty(),
        Value::Object(_) => true,
    }
}

fn ex_make_arg(vm: &mut Vm) -> MacroArg {
    MacroArg {
        dic: new_dict(vm),
        names: new_arg_array(vm),
    }
}

fn ex_arg_assign(vm: &mut Vm, dst: &MacroArg, src_dic: ObjId, src_names: ObjId) {
    dict_assign_from(vm, dst.dic, src_dic);
    array_copy_items(vm, dst.names, src_names);
}

fn ex_arg_from_save_array(vm: &mut Vm, arr: ObjId) -> MacroArg {
    let arg = ex_make_arg(vm);
    let count = array_count(vm, arr);
    let mut i = 0;
    while i < count {
        let name = vm
            .get_index(&Value::Object(arr), &Value::Integer(i))
            .unwrap_or(Value::Void);
        let value = vm
            .get_index(&Value::Object(arr), &Value::Integer(i + 1))
            .unwrap_or(Value::Void);
        ex_args_add_value(vm, &arg, &name, value);
        i += 2;
    }
    arg
}

fn ex_args_add_value(vm: &mut Vm, arg: &MacroArg, name: &Value, value: Value) {
    let key = tjs2::ops::to_string(name);
    dset(vm, arg.dic, &key, value);
    array_push(vm, arg.names, name.clone());
}

fn ex_args_clear(vm: &mut Vm, st: &KagState) {
    if let Some(d) = st.dic_obj {
        if let Some(o) = vm.arena.get_mut(d) {
            o.props.clear();
        }
    }
    if let Some(n) = st.arg_names {
        array_clear(vm, n);
    }
}

fn ex_args_add_str(vm: &mut Vm, st: &mut KagState, name: &str, value: Value) {
    let d = match st.dic_obj {
        Some(d) => d,
        None => {
            st.ensure_dicts(vm);
            st.dic_obj.unwrap()
        }
    };
    let n = st.arg_names.unwrap();
    dset(vm, d, name, value);
    array_push(vm, n, Value::string(name.to_string()));
}

fn ex_args_add_variant(vm: &mut Vm, st: &mut KagState, name: &Value, value: Value) {
    let key = tjs2::ops::to_string(name);
    let d = st.dic_obj.unwrap();
    let n = st.arg_names.unwrap();
    dset(vm, d, &key, value);
    array_push(vm, n, name.clone());
}

fn ex_args_get(vm: &mut Vm, st: &KagState, name: &str) -> Value {
    match st.dic_obj {
        Some(d) => dget(vm, d, name),
        None => Value::Void,
    }
}

fn ex_args_get_return(vm: &mut Vm, st: &mut KagState) -> Value {
    let d = st.dic_obj.unwrap();
    let n = st.arg_names.unwrap();
    dset(vm, d, "taglist", Value::Object(n));
    Value::Object(d)
}

fn ex_args_save_array(vm: &mut Vm, arg: &MacroArg) -> Value {
    let mut items = Vec::new();
    let count = array_count(vm, arg.names);
    for i in 0..count {
        let name = vm
            .get_index(&Value::Object(arg.names), &Value::Integer(i))
            .unwrap_or(Value::Void);
        let key = tjs2::ops::to_string(&name);
        let value = dget(vm, arg.dic, &key);
        items.push(name);
        items.push(value);
    }
    tjs2::new_array(vm, items)
}

fn ex_args_extract_into_current(vm: &mut Vm, st: &mut KagState, src: &MacroArg) -> Result<(), TjsThrow> {
    // ArgValue::extract(*) : iterate names array order, skip "tagname".
    let count = array_count(vm, src.names);
    for i in 0..count {
        let name = vm
            .get_index(&Value::Object(src.names), &Value::Integer(i))
            .unwrap_or(Value::Void);
        if tjs2::ops::to_string(&name) == "tagname" {
            continue;
        }
        let key = tjs2::ops::to_string(&name);
        let value = dget(vm, src.dic, &key);
        ex_args_add_variant(vm, st, &name, value);
    }
    Ok(())
}

fn dict_assign_from(vm: &mut Vm, dst: ObjId, src: ObjId) {
    if dst == src {
        return;
    }
    let entries: Vec<(String, Value)> = match vm.arena.get(src) {
        Some(o) => o
            .props
            .iter()
            .filter_map(|(k, slot)| match slot {
                tjs2::PropSlot::Data(v) => Some((k.clone(), v.clone())),
                _ => None,
            })
            .collect(),
        None => Vec::new(),
    };
    if let Some(o) = vm.arena.get_mut(dst) {
        o.props.clear();
        for (k, v) in entries {
            o.props.insert(k, tjs2::PropSlot::Data(v));
        }
    }
}

fn utf8_char_len_at(bytes: &[u8], pos: usize) -> usize {
    let b = match bytes.get(pos) {
        Some(b) => *b,
        None => return 0,
    };
    if b == 0 {
        return 0;
    }
    if b < 0x80 {
        1
    } else if b & 0xE0 == 0xC0 {
        2
    } else if b & 0xF0 == 0xE0 {
        3
    } else if b & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}

fn b_at(bytes: &[u8], pos: usize) -> u8 {
    bytes.get(pos).copied().unwrap_or(0)
}

fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn split_scenario(text: &str) -> Vec<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    loop {
        let start = i;
        while i < bytes.len() && bytes[i] != b'\r' && bytes[i] != b'\n' {
            i += 1;
        }
        let mut seg = &bytes[start..i];
        while seg.first() == Some(&b'\t') {
            seg = &seg[1..];
        }
        if i < bytes.len() {
            lines.push(seg.to_vec());
            if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        } else {
            if !seg.is_empty() {
                lines.push(seg.to_vec());
            }
            break;
        }
    }
    lines
}

impl KagState {
    fn ensure_dicts(&mut self, vm: &mut Vm) {
        if self.dic_obj.is_none() {
            self.dic_obj = Some(new_dict(vm));
        }
        if self.arg_names.is_none() {
            self.arg_names = Some(new_arg_array(vm));
        }
        if self.macros.is_none() {
            self.macros = Some(new_dict(vm));
        }
        if self.param_macros.is_none() {
            self.param_macros = Some(new_dict(vm));
        }
        if self.exb_mode && self.attrib_name_macros.is_none() {
            self.attrib_name_macros = Some(new_dict(vm));
        }
    }

    fn break_condition_and_macro(&mut self) {
        self.recording_macro = false;
        self.exclude_level = -1;
        self.exclude_level_stack.clear();
        self.if_level_executed_stack.clear();
        self.if_level = 0;
        self.macro_arg_stack_depth = self.macro_arg_stack_base;
    }

    fn clear_buffer(&mut self) {
        self.lines.clear();
        self.label_aliases.clear();
        self.label_cache.clear();
        self.label_cached = false;
        self.storage_name.clear();
        self.storage_short_name.clear();
        self.cur_line_str.clear();
        self.cur_line = 0;
        self.cur_pos = 0;
        self.line_buffer_using = false;
        self.break_condition_and_macro();
    }

    fn rewind(&mut self) {
        self.cur_line = 0;
        self.cur_pos = 0;
        self.cur_line_str = self.lines.first().cloned().unwrap_or_default();
        self.line_buffer_using = false;
        self.break_condition_and_macro();
    }

    fn ensure_label_cache(&mut self) -> Result<(), TjsThrow> {
        if self.label_cached {
            return Ok(());
        }
        let n = self.lines.len();
        let mut aliases = vec![String::new(); n];
        let mut cache: HashMap<String, (usize, i64)> = HashMap::new();
        let mut prev = String::new();
        for i in 0..n {
            let line = self.lines[i].clone();
            if line.len() >= 2 && line[0] == b'*' {
                let end = line.iter().position(|&b| b == b'|').unwrap_or(line.len());
                let mut label = String::from_utf8_lossy(&line[..end]).into_owned();
                if label.len() == 1 {
                    if prev.is_empty() {
                        return Err(TjsThrow::error(
                            "Can not ommit first label name in scenario.",
                        ));
                    }
                    label = prev.clone();
                }
                prev = label.clone();
                if let Some(e) = cache.get_mut(&label) {
                    e.1 += 1;
                    let base = label.clone();
                    label = format!("{}:{}", base, e.1);
                }
                cache.insert(label.clone(), (i, 1));
                aliases[i] = label;
            }
        }
        self.label_aliases = aliases;
        self.label_cache = cache;
        self.label_cached = true;
        Ok(())
    }

    fn macro_top(&self) -> Option<ObjId> {
        if self.macro_arg_stack_depth == 0 {
            None
        } else {
            self.macro_args
                .get(self.macro_arg_stack_depth - 1)
                .map(|a| a.dic)
        }
    }

    fn macro_top_arg(&self) -> Option<MacroArg> {
        if self.macro_arg_stack_depth == 0 {
            None
        } else {
            self.macro_args.get(self.macro_arg_stack_depth - 1).copied()
        }
    }

    fn push_macro_args(&mut self, vm: &mut Vm) -> Result<(), TjsThrow> {
        let depth = self.macro_arg_stack_depth;
        let src_dic = self.dic_obj.unwrap_or_else(|| new_dict(vm));
        let src_names = self.arg_names.unwrap_or_else(|| new_arg_array(vm));
        if self.macro_args.len() > depth {
            let dst = self.macro_args[depth];
            ex_arg_assign(vm, &dst, src_dic, src_names);
        } else {
            if depth > self.macro_args.len() {
                return Err(TjsThrow::error("internal error"));
            }
            let arg = ex_make_arg(vm);
            ex_arg_assign(vm, &arg, src_dic, src_names);
            self.macro_args.push(arg);
        }
        self.macro_arg_stack_depth += 1;
        Ok(())
    }

    fn pop_macro_args(&mut self) -> Result<(), TjsThrow> {
        if self.macro_arg_stack_depth == 0 {
            return Err(syntax_error());
        }
        self.macro_arg_stack_depth -= 1;
        Ok(())
    }

    fn clear_macro_args(&mut self) {
        self.macro_args.clear();
        self.macro_arg_stack_depth = 0;
    }

    fn find_nearest_label(&mut self, start: i64) -> Result<(i64, String), TjsThrow> {
        self.ensure_label_cache()?;
        let mut start = start - 1;
        let mut label = String::new();
        while start >= 0 {
            let idx = start as usize;
            if self.lines[idx].first() == Some(&b'*') {
                label = self.label_aliases.get(idx).cloned().unwrap_or_default();
                break;
            }
            start -= 1;
        }
        if start < 0 {
            label.clear();
        }
        Ok((start, label))
    }

    fn push_call_stack(&mut self) -> Result<(), TjsThrow> {
        let (mut labelline, labelname) = self.find_nearest_label(self.cur_line as i64)?;
        if labelline < 0 {
            labelline = 0;
        }
        let curline_content = if self.cur_line < self.lines.len() {
            self.lines[self.cur_line].clone()
        } else {
            Vec::new()
        };
        self.call_stack.push(CallFrame {
            storage: self.storage_name.clone(),
            label: labelname,
            offset: self.cur_line as i64 - labelline,
            org_line_str: curline_content,
            line_buffer: self.line_buffer.clone(),
            pos: self.cur_pos as i64,
            line_buffer_using: self.line_buffer_using,
            macro_arg_stack_base: self.macro_arg_stack_base,
            macro_arg_stack_depth: self.macro_arg_stack_depth,
            exclude_level_stack: self.exclude_level_stack.clone(),
            exclude_level: self.exclude_level,
            if_level_executed_stack: self.if_level_executed_stack.clone(),
            if_level: self.if_level,
        });
        self.macro_arg_stack_base = self.macro_arg_stack_depth;
        Ok(())
    }

    fn clear_call_stack(&mut self) {
        self.call_stack.clear();
        self.macro_arg_stack_base = 0;
        self.macro_arg_stack_depth = 0;
    }

    fn store_int_stack(stack: &[i64]) -> String {
        let mut s = String::new();
        for &v in stack {
            s.push_str(&format!("{:08x}", v as u32));
        }
        s
    }

    fn store_bool_stack(stack: &[bool]) -> String {
        stack.iter().map(|&b| if b { '1' } else { '0' }).collect()
    }

    fn restore_int_stack(s: &str) -> Vec<i64> {
        let bytes = s.as_bytes();
        let mut out = Vec::new();
        let n = bytes.len() / 8;
        for i in 0..n {
            let mut v: u32 = 0;
            for j in 0..8 {
                let c = bytes[i * 8 + j];
                let d = if c <= b'9' {
                    (c - b'0') as u32
                } else {
                    (c - b'a' + 10) as u32
                };
                v = (v << 4) | (d & 0xF);
            }
            out.push(v as i32 as i64);
        }
        out
    }

    fn restore_bool_stack(s: &str) -> Vec<bool> {
        s.bytes().map(|b| b == b'1').collect()
    }
}

fn take_state(vm: &mut Vm, this: ObjId) -> Result<KagState, TjsThrow> {
    vm.native_state_mut::<KagParserSlot>(this)?
        .state
        .take()
        .ok_or_else(|| TjsThrow::error("KAGParser is busy"))
}

fn put_state(vm: &mut Vm, this: ObjId, st: KagState) {
    if let Ok(mut slot) = vm.native_state_mut::<KagParserSlot>(this) {
        slot.state = Some(st);
    }
}

fn with_state<F>(vm: &mut Vm, this: ObjId, f: F) -> Result<Value, TjsThrow>
where
    F: FnOnce(&mut Vm, &mut KagState) -> Result<Value, TjsThrow>,
{
    let mut st = take_state(vm, this)?;
    let r = f(vm, &mut st);
    put_state(vm, this, st);
    r
}

/// Run a piece of script-callback VM work while keeping the shared state
/// visible to re-entrant KAGParser property/method accesses.
fn run_script<F>(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    f: F,
) -> Result<Value, TjsThrow>
where
    F: FnOnce(&mut Vm) -> Result<Value, TjsThrow>,
{
    let saved = std::mem::take(st);
    vm.native_state_mut::<KagParserSlot>(this)?.state = Some(saved);
    let r = f(vm);
    if let Ok(mut slot) = vm.native_state_mut::<KagParserSlot>(this) {
        if let Some(s) = slot.state.take() {
            *st = s;
        }
    }
    r
}

fn read_state<R>(vm: &mut Vm, this: ObjId, f: impl FnOnce(&KagState) -> R) -> Result<R, TjsThrow> {
    let st = take_state(vm, this)?;
    let r = f(&st);
    put_state(vm, this, st);
    Ok(r)
}

fn update_state<F>(vm: &mut Vm, this: ObjId, f: F) -> Result<(), TjsThrow>
where
    F: FnOnce(&mut Vm, &mut KagState) -> Result<(), TjsThrow>,
{
    let mut st = take_state(vm, this)?;
    let r = f(vm, &mut st);
    put_state(vm, this, st);
    r
}

// ---------------------------------------------------------------------------
// Owner callbacks / expression evaluation
// ---------------------------------------------------------------------------

fn owner_of(st: &KagState, this: ObjId) -> ObjId {
    st.owner.unwrap_or(this)
}

fn callback(
    vm: &mut Vm,
    owner: ObjId,
    name: &str,
    args: Vec<Value>,
) -> Result<Value, TjsThrow> {
    if vm.has_member(owner, name)? {
        vm.invoke_member(owner, name, args)
    } else {
        Ok(Value::Void)
    }
}

fn eval_exp(vm: &mut Vm, owner: ObjId, exp: &str) -> Result<Value, TjsThrow> {
    vm.eval_expression_with_this(exp, Some(owner))
}

fn eval_exp_sync(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    owner: ObjId,
    exp: &str,
) -> Result<Value, TjsThrow> {
    let e = exp.to_string();
    run_script(vm, this, st, |vm| eval_exp(vm, owner, &e))
}

fn apply_step_next(st: &mut KagState, multi_line: usize, ldelim: u8) {
    if multi_line > st.cur_line {
        st.cur_line = multi_line + 1;
        st.cur_pos = 0;
        st.line_buffer_using = false;
    } else if ldelim == 0 {
        st.cur_line += 1;
        st.cur_pos = 0;
        st.line_buffer_using = false;
    } else {
        st.cur_pos += 1;
    }
}

// ---------------------------------------------------------------------------
// Loading / navigation
// ---------------------------------------------------------------------------

fn load_scenario(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    name: &str,
) -> Result<(), TjsThrow> {
    st.break_condition_and_macro();
    if st.storage_name == name {
        st.rewind();
    } else {
        st.clear_buffer();
        let owner = owner_of(st, this);
        let param = Value::string(name.to_string());
        let ret = run_script(vm, this, st, |vm| {
            callback(vm, owner, "onScenarioLoad", vec![param.clone()])
        })?;
        let text = if let Value::String(s) = &ret {
            s.to_string()
        } else {
            let found = krkr_core::main::plugin::storage_read_text_vm(vm, name, "");
            match found {
                Some(t) => t,
                None => {
                    return Err(TjsThrow::error(format!(
                        "storage '{}' was not found",
                        name
                    )))
                }
            }
        };
        let lines = split_scenario(&text);
        if lines.is_empty() {
            return Err(TjsThrow::error(format!(
                "Readed scenario file {} is empty.",
                name
            )));
        }
        st.lines = lines;
        st.label_aliases.clear();
        st.label_cache.clear();
        st.label_cached = false;
        st.rewind();
        st.storage_name = name.to_string();
        st.storage_short_name = krkr_core::filesystem::storage::StorageManager::extract_storage_name(name);
    }
    let owner = owner_of(st, this);
    if vm.has_member(owner, "onScenarioLoaded")? {
        let sname = st.storage_name.clone();
        run_script(vm, this, st, |vm| {
            let _ = vm.invoke_member(owner, "onScenarioLoaded", vec![Value::string(sname)])?;
            Ok(Value::Void)
        })?;
    }
    Ok(())
}

fn go_to_label(st: &mut KagState, name: &str) -> Result<(), TjsThrow> {
    if name.is_empty() {
        return Ok(());
    }
    st.ensure_label_cache()?;
    let hit = st.label_cache.get(name).map(|e| e.0);
    let line = match hit {
        Some(l) => l,
        None => {
            return Err(TjsThrow::error(format!(
                "Label {} not found in scenario file {}.",
                name, st.storage_name
            )))
        }
    };
    let linebytes = st.lines[line].clone();
    let alias = st.label_aliases.get(line).cloned().unwrap_or_default();
    let page = match linebytes.iter().position(|&b| b == b'|') {
        Some(p) => String::from_utf8_lossy(&linebytes[p + 1..]).into_owned(),
        None => String::new(),
    };
    st.cur_label = alias;
    st.cur_page = page;
    st.cur_line = line;
    st.cur_pos = 0;
    st.line_buffer_using = false;
    st.break_condition_and_macro();
    Ok(())
}

fn go_to_storage_and_label(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    storage: &str,
    label: &str,
) -> Result<(), TjsThrow> {
    if !storage.is_empty() {
        load_scenario(vm, this, st, storage)?;
    }
    if !label.is_empty() {
        go_to_label(st, label)?;
    }
    Ok(())
}

fn clear_all(vm: &mut Vm, this: ObjId, st: &mut KagState) -> Result<(), TjsThrow> {
    let _ = vm;
    let _ = this;
    st.clear_buffer();
    st.clear_macro_args();
    st.clear_call_stack();
    Ok(())
}

// ---------------------------------------------------------------------------
// SkipCommentOrLabel
// ---------------------------------------------------------------------------

fn is_script_start(line: &[u8]) -> bool {
    line == b"[iscript]" || line == b"[iscript]\\" || line == b"@iscript"
}

fn is_script_end(line: &[u8]) -> bool {
    line == b"[endscript]" || line == b"[endscript]\\" || line == b"@endscript"
}

fn skip_comment_or_label(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
) -> Result<bool, TjsThrow> {
    st.ensure_label_cache()?;
    st.cur_pos = 0;
    loop {
        if st.cur_line >= st.lines.len() {
            return Ok(false);
        }
        let line = st.lines[st.cur_line].clone();
        if line.first() == Some(&b';') {
            st.cur_line += 1;
            continue;
        }
        if line.first() == Some(&b'*') {
            if st.recording_macro {
                return Err(TjsThrow::error(
                    "Label in macro 'iscript' is illegal.",
                ));
            }
            let pagename = line.iter().position(|&b| b == b'|');
            let alias = st.label_aliases.get(st.cur_line).cloned().unwrap_or_default();
            st.cur_label = alias;
            st.cur_page = match pagename {
                Some(p) => String::from_utf8_lossy(&line[p + 1..]).into_owned(),
                None => String::new(),
            };
            let owner = owner_of(st, this);
            if vm.has_member(owner, "onLabel")? {
                let mut args = vec![Value::string(st.cur_label.clone())];
                if pagename.is_some() {
                    args.push(Value::string(st.cur_page.clone()));
                } else {
                    args.push(Value::Void);
                }
                run_script(vm, this, st, |vm| {
                    let _ = vm.invoke_member(owner, "onLabel", args.clone())?;
                    Ok(Value::Void)
                })?;
            }
            st.cur_line += 1;
            continue;
        }
        if is_script_start(&line) {
            if st.recording_macro {
                return Err(TjsThrow::error(
                    "Label in macro 'iscript' is illegal.",
                ));
            }
            st.cur_line += 1;
            let script_start = st.cur_line;
            let mut script = String::new();
            while st.cur_line < st.lines.len() {
                let l = st.lines[st.cur_line].clone();
                if is_script_end(&l) {
                    break;
                }
                if st.exclude_level == -1 {
                    script.push_str(&String::from_utf8_lossy(&l));
                    script.push_str("\r\n");
                }
                st.cur_line += 1;
            }
            if st.cur_line >= st.lines.len() {
                return Err(TjsThrow::error(
                    "Matched [endscript] or @endscript not found.",
                ));
            }
            if st.exclude_level == -1 {
                let owner = owner_of(st, this);
                if vm.has_member(owner, "onScript")? {
                    let storage_short = st.storage_short_name.clone();
                    run_script(vm, this, st, |vm| {
                        let _ = vm.invoke_member(
                            owner,
                            "onScript",
                            vec![
                                Value::string(script.clone()),
                                Value::string(storage_short.clone()),
                                Value::Integer(script_start as i64),
                            ],
                        )?;
                        Ok(Value::Void)
                    })?;
                }
            }
            st.cur_line += 1;
            continue;
        }
        break;
    }
    if st.cur_line >= st.lines.len() {
        return Ok(false);
    }
    st.cur_line_str = st.lines[st.cur_line].clone();
    st.line_buffer_using = false;
    Ok(true)
}

// ---------------------------------------------------------------------------
// PopCallStack
// ---------------------------------------------------------------------------

fn pop_call_stack(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    storage: &str,
    label: &str,
) -> Result<(), TjsThrow> {
    if st.call_stack.is_empty() {
        return Err(TjsThrow::error(
            "'return' is not matched to any 'call' ( 'return' is unexpected )",
        ));
    }
    let data = st.call_stack.last().cloned().unwrap();
    st.macro_arg_stack_base = data.macro_arg_stack_depth;
    st.macro_arg_stack_depth = data.macro_arg_stack_depth;
    if !storage.is_empty() || !label.is_empty() {
        go_to_storage_and_label(vm, this, st, storage, label)?;
    } else {
        load_scenario(vm, this, st, &data.storage)?;
        if !data.label.is_empty() {
            go_to_label(st, &data.label)?;
        }
        let nc = st.cur_line as i64 + data.offset;
        if nc > st.lines.len() as i64 {
            return Err(TjsThrow::error(
                "Lost return position due to the scenario file changed.",
            ));
        }
        st.cur_line = nc.max(0) as usize;
        if st.cur_line < st.lines.len() && st.lines[st.cur_line] != data.org_line_str {
            return Err(TjsThrow::error(
                "Lost return position due to the scenario file changed.",
            ));
        }
        if data.line_buffer_using {
            st.line_buffer = data.line_buffer.clone();
            st.cur_line_str = data.line_buffer.clone();
            st.line_buffer_using = true;
        } else if st.cur_line < st.lines.len() {
            st.cur_line_str = st.lines[st.cur_line].clone();
            st.line_buffer_using = false;
        }
        st.cur_pos = data.pos.max(0) as usize;
        st.exclude_level_stack = data.exclude_level_stack.clone();
        st.exclude_level = data.exclude_level;
        st.if_level_executed_stack = data.if_level_executed_stack.clone();
        st.if_level = data.if_level;
    }
    st.macro_arg_stack_base = data.macro_arg_stack_base;
    st.call_stack.pop();
    let owner = owner_of(st, this);
    if vm.has_member(owner, "onAfterReturn")? {
        run_script(vm, this, st, |vm| {
            let _ = vm.invoke_member(owner, "onAfterReturn", Vec::new())?;
            Ok(Value::Void)
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GetNextTag
// ---------------------------------------------------------------------------

#[derive(PartialEq, Eq, Clone, Copy)]
enum TagKind {
    Other,
    If,
    Else,
    Elsif,
    Ignore,
    Endif,
    Endignore,
    Emb,
    Macro,
    Endmacro,
    Macropop,
    Erasemacro,
    Jump,
    Call,
    Return,
    Pmacro,
    Erasepmacro,
    Amacro,
    Eraseamacro,
}

fn tag_kind(name: &str, exb: bool) -> TagKind {
    match name {
        "if" => TagKind::If,
        "ignore" => TagKind::Ignore,
        "endif" => TagKind::Endif,
        "endignore" => TagKind::Endignore,
        "else" => TagKind::Else,
        "elsif" => TagKind::Elsif,
        "emb" => TagKind::Emb,
        "macro" => TagKind::Macro,
        "endmacro" => TagKind::Endmacro,
        "macropop" => TagKind::Macropop,
        "erasemacro" => TagKind::Erasemacro,
        "jump" => TagKind::Jump,
        "call" => TagKind::Call,
        "return" => TagKind::Return,
        "pmacro" => TagKind::Pmacro,
        "erasepmacro" => TagKind::Erasepmacro,
        "amacro" if exb => TagKind::Amacro,
        "eraseamacro" if exb => TagKind::Eraseamacro,
        _ => TagKind::Other,
    }
}

/// Returns `Ok(None)` when there are no more tags (`void` in TJS).
fn ex_entry_param(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    condition: &mut bool,
    attribname: &str,
    value: &str,
    entity: bool,
    macroarg: bool,
) -> Result<Option<Value>, TjsThrow> {
    // KAGParserExb: attribute-name macro (amacro) redirection.
    if st.exb_mode {
        if let Some(am) = st.attrib_name_macros {
            let mapped = dget(vm, am, attribname);
            if let Value::String(name_buf) = mapped {
                let mapped_name = name_buf.to_string();
                if let Some(v) = ex_entry_param(
                    vm,
                    this,
                    st,
                    condition,
                    &mapped_name,
                    value,
                    entity,
                    macroarg,
                )? {
                    ex_args_add_str(vm, st, &mapped_name, v);
                }
                return Ok(None);
            }
        }
    }

    // extract parameter macro
    if let Some(pm) = st.param_macros {
        let pv = dget(vm, pm, attribname);
        if let Value::Object(pid) = pv {
            let count = array_count(vm, pid);
            let mut i = 0i64;
            while i < count {
                let nvar = vm
                    .get_index(&Value::Object(pid), &Value::Integer(i))
                    .unwrap_or(Value::Void);
                let pvar = vm
                    .get_index(&Value::Object(pid), &Value::Integer(i + 1))
                    .unwrap_or(Value::Void);
                let name = tjs2::ops::to_string(&nvar);
                let mut param = tjs2::ops::to_string(&pvar);
                let mut e = false;
                let mut m = false;
                if param.starts_with('&') {
                    e = true;
                    param = param[1..].to_string();
                } else if param.starts_with('%') {
                    m = true;
                    param = param[1..].to_string();
                }
                if let Some(v) =
                    ex_entry_param(vm, this, st, condition, &name, &param, e, m)?
                {
                    ex_args_add_str(vm, st, &name, v);
                }
                i += 2;
            }
            return Ok(None);
        }
    }

    let out;
    if entity {
        let owner = owner_of(st, this);
        let r = eval_exp_sync(vm, this, st, owner, value)?;
        out = if r.is_void() {
            Value::Void
        } else {
            Value::string(tjs2::ops::to_string(&r))
        };
    } else if macroarg {
        let mut vv = Value::Void;
        if let Some(args) = st.macro_top() {
            let (name, default) = match value.find('|') {
                Some(i) => (&value[..i], Some(&value[i + 1..])),
                None => (value, None),
            };
            vv = vm
                .get_prop_value(&Value::Object(args), name)
                .unwrap_or(Value::Void);
            if vv.is_void() {
                if let Some(d) = default {
                    vv = Value::string(d.to_string());
                }
            }
        } else {
            vv = Value::string(value.to_string());
        }
        out = vv;
    } else {
        out = Value::string(value.to_string());
    }
    if attribname == "cond" {
        let exp = tjs2::ops::to_string(&out);
        let owner = owner_of(st, this);
        let val = eval_exp_sync(vm, this, st, owner, &exp)?;
        *condition = variant_bool(&val);
        return Ok(None);
    }
    Ok(Some(out))
}

fn get_next_tag(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
) -> Result<Option<Value>, TjsThrow> {
    st.ensure_dicts(vm);
    'parse_start: loop {
        loop {
            ex_args_clear(vm, st);

            if st.interrupted {
                st.interrupted = false;
                ex_args_add_str(vm, st, "tagname", Value::string("interrupt"));
                return Ok(Some(ex_args_get_return(vm, st)));
            }
            if st.cur_line >= st.lines.len() {
                return Ok(None);
            }
            let tagstartpos = st.cur_pos;

            if !st.line_buffer_using && st.cur_pos == 0 {
                if !skip_comment_or_label(vm, this, st)? {
                    return Ok(None);
                }
            }

            if !st.ignore_cr {
                let cs = &st.cur_line_str;
                let c = b_at(cs, st.cur_pos);
                if (c == b'\\' && b_at(cs, st.cur_pos + 1) == 0)
                    || (c == 0
                        && st.cur_pos >= 3
                        && b_at(cs, st.cur_pos - 3) == b'['
                        && b_at(cs, st.cur_pos - 2) == b'p'
                        && b_at(cs, st.cur_pos - 1) == b']')
                {
                    st.cur_line += 1;
                    st.cur_pos = 0;
                    st.line_buffer_using = false;
                    continue;
                }
                if c == 0 {
                    st.tag_line = st.cur_line as i64;
                    ex_args_add_str(vm, st, "tagname", Value::string("r"));
                    ex_args_add_str(vm, st, "eol", Value::string("true"));
                    if st.recording_macro {
                        st.recording_macro_str.push_str("[r eol=true]");
                    }
                    st.cur_line += 1;
                    st.cur_pos = 0;
                    st.line_buffer_using = false;
                    if !st.recording_macro && st.exclude_level == -1 {
                        return Ok(Some(ex_args_get_return(vm, st)));
                    }
                    continue;
                }
            }

            let ldelim: u8;
            let cur_char = b_at(&st.cur_line_str, st.cur_pos);
            if !st.line_buffer_using
                && st.cur_pos == 0
                && b_at(&st.cur_line_str, 0) == b'@'
            {
                ldelim = 0;
            } else {
                if cur_char != b'['
                    || (cur_char == b'[' && b_at(&st.cur_line_str, st.cur_pos + 1) == b'[')
                {
                    let ch_len = utf8_char_len_at(&st.cur_line_str, st.cur_pos);
                    st.tag_line = st.cur_line as i64;
                    if ch_len == 0 {
                        st.cur_line += 1;
                        st.cur_pos = 0;
                        st.line_buffer_using = false;
                        continue;
                    } else if ch_len == 1 && cur_char == b'\t' {
                        st.cur_pos += 1;
                        continue;
                    } else if ch_len > 0 && cur_char != b'\n' {
                        ex_args_add_str(vm, st, "tagname", Value::string("ch"));
                        let text = String::from_utf8_lossy(
                            &st.cur_line_str[st.cur_pos..(st.cur_pos + ch_len)
                                .min(st.cur_line_str.len())],
                        )
                        .into_owned();
                        ex_args_add_str(vm, st, "text", Value::string(text.clone()));
                        if st.recording_macro {
                            if ch_len == 1 && cur_char == b'[' {
                                st.recording_macro_str.push_str("[[");
                            } else {
                                st.recording_macro_str.push_str(&text);
                            }
                        }
                    } else {
                        ex_args_add_str(vm, st, "tagname", Value::string("r"));
                        if st.recording_macro {
                            st.recording_macro_str.push_str("[r]");
                        }
                    }
                    if ch_len == 1 && cur_char == b'[' {
                        st.cur_pos += 1;
                    }
                    st.cur_pos += ch_len;
                    if !st.recording_macro && st.exclude_level == -1 {
                        return Ok(Some(ex_args_get_return(vm, st)));
                    }
                    continue;
                }
                ldelim = b']';
            }

            // --- a tag ---
            let mut condition = true;
            st.tag_line = st.cur_line as i64;
            let tagstart = st.cur_pos;
            st.cur_pos += 1;
            if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                return Err(syntax_error());
            }
            while is_ws(b_at(&st.cur_line_str, st.cur_pos)) {
                st.cur_pos += 1;
            }
            if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                return Err(syntax_error());
            }
            let tagnamestart = st.cur_pos;
            while {
                let c = b_at(&st.cur_line_str, st.cur_pos);
                c != 0 && !is_ws(c) && c != ldelim
            } {
                st.cur_pos += 1;
            }
            if tagnamestart == st.cur_pos {
                return Err(syntax_error());
            }
            let tagname = String::from_utf8_lossy(
                &st.cur_line_str[tagnamestart..st.cur_pos.min(st.cur_line_str.len())],
            )
            .to_lowercase();
            ex_args_add_str(vm, st, "tagname", Value::string(tagname.clone()));
            let tagkind = if st.process_special_tags {
                tag_kind(&tagname, st.exb_mode)
            } else {
                TagKind::Other
            };
            if tagkind == TagKind::Macro {
                st.recording_macro_name.clear();
            }
            let mut multi_line = st.cur_line;

            // --- attribute loop ---
            'attr: loop {
                while is_ws(b_at(&st.cur_line_str, st.cur_pos)) {
                    st.cur_pos += 1;
                }
                if b_at(&st.cur_line_str, st.cur_pos) == ldelim {
                    // tag ended
                    let mut ismacro: Option<String> = None;
                    if condition && st.exclude_level == -1 {
                        if tagkind == TagKind::Endmacro {
                            if !st.recording_macro {
                                return Err(syntax_error());
                            }
                            st.recording_macro = false;
                            st.recording_macro_str.push_str("[macropop]");
                            let macros = st.macros.unwrap();
                            let mname = st.recording_macro_name.clone();
                            let mval = st.recording_macro_str.clone();
                            dset(vm, macros, &mname, Value::string(mval));
                        }
                        if st.recording_macro {
                            if ldelim != 0 {
                                let end = (st.cur_pos + 1).min(st.cur_line_str.len());
                                let seg =
                                    &st.cur_line_str[tagstart.min(st.cur_line_str.len())..end];
                                st.recording_macro_str
                                    .push_str(&String::from_utf8_lossy(seg));
                            } else if st.cur_pos - tagstart >= 1 {
                                let seg = &st.cur_line_str[(tagstart + 1)
                                    .min(st.cur_line_str.len())
                                    ..st.cur_pos.min(st.cur_line_str.len())];
                                st.recording_macro_str.push('[');
                                st.recording_macro_str
                                    .push_str(&String::from_utf8_lossy(seg));
                                st.recording_macro_str.push(']');
                            }
                            apply_step_next(st, multi_line, ldelim);
                            break 'attr;
                        }
                        let macros = st.macros.unwrap();
                        let mv = dget(vm, macros, &tagname);
                        if !mv.is_void() {
                            ismacro = Some(tjs2::ops::to_string(&mv));
                        }
                    }

                    if tagkind == TagKind::Other && ismacro.is_none() {
                        apply_step_next(st, multi_line, ldelim);
                        if condition && st.exclude_level == -1 {
                            return Ok(Some(ex_args_get_return(vm, st)));
                        }
                        break 'attr;
                    }

                    if tagkind == TagKind::If || tagkind == TagKind::Ignore {
                        st.if_level += 1;
                        st.if_level_executed_stack.push(false);
                        st.exclude_level_stack.push(st.exclude_level);
                        if st.exclude_level == -1 {
                            let exp =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "exp"));
                            if exp.is_empty() {
                                return Err(syntax_error());
                            }
                            let owner = owner_of(st, this);
                            let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                            let mut cond = variant_bool(&val);
                            if tagkind == TagKind::Ignore {
                                cond = !cond;
                            }
                            if let Some(last) = st.if_level_executed_stack.last_mut() {
                                *last = cond;
                            }
                            if !cond {
                                st.exclude_level = st.if_level;
                            }
                        }
                    }

                    if tagkind == TagKind::Elsif {
                        if !st.if_level_executed_stack.is_empty() {
                            if *st.if_level_executed_stack.last().unwrap() {
                                st.exclude_level = st.if_level;
                            } else if st.if_level == st.exclude_level {
                                let exp =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "exp"));
                                if exp.is_empty() {
                                    return Err(syntax_error());
                                }
                                let owner = owner_of(st, this);
                                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                                if variant_bool(&val) {
                                    if let Some(last) = st.if_level_executed_stack.last_mut() {
                                        *last = true;
                                    }
                                    st.exclude_level = -1;
                                }
                            }
                        }
                    }

                    if tagkind == TagKind::Else {
                        if !st.if_level_executed_stack.is_empty() {
                            if *st.if_level_executed_stack.last().unwrap() {
                                st.exclude_level = st.if_level;
                            } else if st.if_level == st.exclude_level {
                                if let Some(last) = st.if_level_executed_stack.last_mut() {
                                    *last = true;
                                }
                                st.exclude_level = -1;
                            }
                        }
                    }

                    if tagkind == TagKind::Endif || tagkind == TagKind::Endignore {
                        if let Some(lvl) = st.exclude_level_stack.pop() {
                            st.exclude_level = lvl;
                        }
                        st.if_level_executed_stack.pop();
                        st.if_level -= 1;
                        if st.if_level < 0 {
                            st.if_level = 0;
                        }
                        apply_step_next(st, multi_line, ldelim);
                        break 'attr;
                    }

                    if condition && st.exclude_level == -1 {
                        if tagkind == TagKind::Emb
                            || (ismacro.is_some() && tagkind == TagKind::Other)
                        {
                            // embed string
                            if ldelim != 0 {
                                st.cur_pos += 1;
                            }
                            let rest_start = st.cur_pos.min(st.cur_line_str.len());
                            let prefix = st.cur_line_str
                                [..tagstartpos.min(st.cur_line_str.len())]
                                .to_vec();
                            let rest = st.cur_line_str[rest_start..].to_vec();
                            let mut newbuf = prefix;
                            if let Some(mc) = ismacro.as_ref() {
                                newbuf.extend_from_slice(mc.as_bytes());
                            } else {
                                let exp =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "exp"));
                                if exp.is_empty() {
                                    return Err(syntax_error());
                                }
                                let owner = owner_of(st, this);
                                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                                let s = tjs2::ops::to_string(&val);
                                let sb = s.as_bytes();
                                let ev = ex_args_get(vm, st, "escape");
                                let escape = if ev.is_void() {
                                    true
                                } else {
                                    variant_bool(&ev)
                                };
                                for &b in sb {
                                    if escape && b == b'[' {
                                        newbuf.push(b'[');
                                        newbuf.push(b'[');
                                    } else {
                                        newbuf.push(b);
                                    }
                                }
                            }
                            newbuf.extend_from_slice(&rest);
                            if ldelim == 0 && !st.ignore_cr {
                                newbuf.push(b'\\');
                            }
                            st.line_buffer = newbuf.clone();
                            st.cur_line_str = newbuf;
                            st.cur_pos = tagstartpos;
                            st.line_buffer_using = true;
                            if ismacro.is_some() {
                                st.push_macro_args(vm)?;
                            }
                            break 'attr;
                        } else if tagkind == TagKind::Jump {
                            let storage =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "storage"));
                            let target =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "target"));
                            let owner = owner_of(st, this);
                            let mut process = true;
                            if vm.has_member(owner, "onJump")? {
                                let dic_id = st.dic_obj.unwrap();
                                let res = run_script(vm, this, st, |vm| {
                                    vm.invoke_member(owner, "onJump", vec![Value::Object(dic_id)])
                                })?;
                                process = variant_bool(&res);
                            }
                            if process {
                                go_to_storage_and_label(vm, this, st, &storage, &target)?;
                                continue 'parse_start;
                            }
                        } else if tagkind == TagKind::Call {
                            let storage =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "storage"));
                            let target =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "target"));
                            let owner = owner_of(st, this);
                            let mut process = true;
                            if vm.has_member(owner, "onCall")? {
                                let dic_id = st.dic_obj.unwrap();
                                let res = run_script(vm, this, st, |vm| {
                                    vm.invoke_member(owner, "onCall", vec![Value::Object(dic_id)])
                                })?;
                                process = variant_bool(&res);
                            }
                            if process {
                                apply_step_next(st, multi_line, ldelim);
                                st.push_call_stack()?;
                                go_to_storage_and_label(vm, this, st, &storage, &target)?;
                                continue 'parse_start;
                            }
                        } else if tagkind == TagKind::Return {
                            let storage =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "storage"));
                            let target =
                                tjs2::ops::to_string(&ex_args_get(vm, st, "target"));
                            let owner = owner_of(st, this);
                            let mut process = true;
                            if vm.has_member(owner, "onReturn")? {
                                let dic_id = st.dic_obj.unwrap();
                                let res = run_script(vm, this, st, |vm| {
                                    vm.invoke_member(owner, "onReturn", vec![Value::Object(dic_id)])
                                })?;
                                process = variant_bool(&res);
                            }
                            if process {
                                pop_call_stack(vm, this, st, &storage, &target)?;
                                continue 'parse_start;
                            }
                        } else {
                            if tagkind == TagKind::Macro {
                                let name =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"))
                                        .to_lowercase();
                                st.recording_macro_name = name;
                                if st.recording_macro_name.is_empty() {
                                    return Err(syntax_error());
                                }
                                st.recording_macro = true;
                                st.recording_macro_str.clear();
                            } else if tagkind == TagKind::Macropop {
                                st.pop_macro_args()?;
                            } else if tagkind == TagKind::Erasemacro {
                                let mname =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"));
                                let macros = st.macros.unwrap();
                                let deleted = {
                                    if let Some(o) = vm.arena.get_mut(macros) {
                                        o.props.remove(&mname).is_some()
                                    } else {
                                        false
                                    }
                                };
                                if !deleted {
                                    return Err(TjsThrow::error(format!(
                                        "Unknown macro \"{}\"",
                                        mname
                                    )));
                                }
                            } else if tagkind == TagKind::Pmacro {
                                let macroname =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"));
                                let mut items = Vec::new();
                                let dic = st.dic_obj.unwrap();
                                let names = st.arg_names.unwrap();
                                let count = array_count(vm, names);
                                for i in 0..count {
                                    let name = vm
                                        .get_index(&Value::Object(names), &Value::Integer(i))
                                        .unwrap_or(Value::Void);
                                    let n = tjs2::ops::to_string(&name);
                                    if n == "name" || n == "tagname" {
                                        continue;
                                    }
                                    let value = dget(vm, dic, &n);
                                    items.push(name);
                                    items.push(value);
                                }
                                let arr = tjs2::new_array(vm, items);
                                let pm = st.param_macros.unwrap();
                                dset(vm, pm, &macroname, arr);
                            } else if tagkind == TagKind::Erasepmacro {
                                let macroname =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"));
                                let pm = st.param_macros.unwrap();
                                let deleted = {
                                    if let Some(o) = vm.arena.get_mut(pm) {
                                        o.props.remove(&macroname).is_some()
                                    } else {
                                        false
                                    }
                                };
                                if !deleted {
                                    return Err(TjsThrow::error(format!(
                                        "Unknown macro \"{}\"",
                                        macroname
                                    )));
                                }
                            } else if tagkind == TagKind::Amacro {
                                let macroname =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"));
                                let target = ex_args_get(vm, st, "target");
                                let am = st.attrib_name_macros.unwrap_or_else(|| {
                                    let id = new_dict(vm);
                                    st.attrib_name_macros = Some(id);
                                    id
                                });
                                dset(vm, am, &macroname, target);
                            } else if tagkind == TagKind::Eraseamacro {
                                let macroname =
                                    tjs2::ops::to_string(&ex_args_get(vm, st, "name"));
                                let am = st.attrib_name_macros.unwrap_or_else(|| new_dict(vm));
                                st.attrib_name_macros = Some(am);
                                let deleted = {
                                    if let Some(o) = vm.arena.get_mut(am) {
                                        o.props.remove(&macroname).is_some()
                                    } else {
                                        false
                                    }
                                };
                                if !deleted {
                                    return Err(TjsThrow::error(format!(
                                        "Unknown macro \"{}\"",
                                        macroname
                                    )));
                                }
                            }
                        }
                    }

                    apply_step_next(st, multi_line, ldelim);
                    break 'attr;
                }

                // multiline tag (backslash at EOL; base strips leading ';',
                // KAGParserExb appends the whole next line)
                if st.multi_line_tag_enabled
                    && b_at(&st.cur_line_str, st.cur_pos) == b'\\'
                    && b_at(&st.cur_line_str, st.cur_pos + 1) == 0
                {
                    multi_line += 1;
                    if multi_line >= st.lines.len() {
                        return Err(syntax_error());
                    }
                    let cur = st.cur_line_str.clone();
                    let next = st.lines[multi_line].clone();
                    let curlen = cur.len().saturating_sub(1);
                    let mut newbuf = Vec::new();
                    newbuf.extend_from_slice(&cur[..curlen.min(cur.len())]);
                    if st.exb_mode {
                        newbuf.extend_from_slice(&next);
                    } else {
                        if next.first() != Some(&b';') {
                            return Err(syntax_error());
                        }
                        if next.len() > 1 {
                            newbuf.extend_from_slice(&next[1..]);
                        }
                    }
                    st.line_buffer = newbuf.clone();
                    st.cur_line_str = newbuf;
                    st.line_buffer_using = true;
                }

                if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                    return Err(syntax_error());
                }

                // attribute name
                if b_at(&st.cur_line_str, st.cur_pos) == b'*' {
                    if !st.recording_macro {
                        if let Some(top) = st.macro_top_arg() {
                            ex_args_extract_into_current(vm, st, &top)?;
                        }
                    }
                    st.cur_pos += 1;
                    while {
                        let c = b_at(&st.cur_line_str, st.cur_pos);
                        c != 0 && is_ws(c)
                    } {
                        st.cur_pos += 1;
                    }
                    continue 'attr;
                }

                let attribnamestart = st.cur_pos;
                while {
                    let c = b_at(&st.cur_line_str, st.cur_pos);
                    c != 0 && !is_ws(c) && c != b'=' && c != ldelim
                } {
                    st.cur_pos += 1;
                }
                let attribname = String::from_utf8_lossy(
                    &st.cur_line_str[attribnamestart..st.cur_pos.min(st.cur_line_str.len())],
                )
                .to_lowercase();
                while is_ws(b_at(&st.cur_line_str, st.cur_pos)) {
                    st.cur_pos += 1;
                }

                let mut entity = false;
                let mut macroarg = false;
                let value;
                if b_at(&st.cur_line_str, st.cur_pos) != b'=' {
                    value = "true".to_string();
                } else {
                    st.cur_pos += 1;
                    if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                        return Err(syntax_error());
                    }
                    while {
                        let c = b_at(&st.cur_line_str, st.cur_pos);
                        c != 0 && is_ws(c)
                    } {
                        st.cur_pos += 1;
                    }
                    if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                        return Err(syntax_error());
                    }
                    let c = b_at(&st.cur_line_str, st.cur_pos);
                    if c == b'&' {
                        entity = true;
                        st.cur_pos += 1;
                    } else if c == b'%' {
                        macroarg = true;
                        st.cur_pos += 1;
                    }
                    let c2 = b_at(&st.cur_line_str, st.cur_pos);
                    let vdelim = if c2 == b'"' || c2 == b'\'' {
                        st.cur_pos += 1;
                        c2
                    } else {
                        0
                    };
                    let valuestart = st.cur_pos;
                    while {
                        let c = b_at(&st.cur_line_str, st.cur_pos);
                        c != 0
                            && if vdelim != 0 {
                                c != vdelim
                            } else {
                                c != ldelim && !is_ws(c)
                            }
                    } {
                        if b_at(&st.cur_line_str, st.cur_pos) == b'`' {
                            st.cur_pos += 1;
                            if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                                return Err(syntax_error());
                            }
                        }
                        st.cur_pos += 1;
                    }
                    if ldelim != 0 && b_at(&st.cur_line_str, st.cur_pos) == 0 {
                        return Err(syntax_error());
                    }
                    let valueend = st.cur_pos.min(st.cur_line_str.len());
                    if vdelim != 0 {
                        st.cur_pos += 1;
                    }
                    let mut bytes =
                        st.cur_line_str[valuestart.min(valueend)..valueend].to_vec();
                    if !bytes.is_empty() {
                        let mut i = 0usize;
                        let mut j = 0usize;
                        if !entity && bytes.get(i) == Some(&b'&') {
                            entity = true;
                            i += 1;
                        }
                        if !macroarg && bytes.get(i) == Some(&b'%') {
                            macroarg = true;
                            i += 1;
                        }
                        while i < bytes.len() {
                            if bytes[i] == b'`' {
                                i += 1;
                                if i >= bytes.len() {
                                    break;
                                }
                            }
                            bytes[j] = bytes[i];
                            j += 1;
                            i += 1;
                        }
                        bytes.truncate(j);
                    }
                    value = String::from_utf8_lossy(&bytes).into_owned();
                }

                // special attribute processing (EntryParam)
                if (!st.recording_macro && st.exclude_level == -1)
                    || tagkind == TagKind::Elsif
                {
                    if let Some(vv) = ex_entry_param(
                        vm,
                        this,
                        st,
                        &mut condition,
                        &attribname,
                        &value,
                        entity,
                        macroarg,
                    )? {
                        ex_args_add_str(vm, st, &attribname, vv);
                    }
                }
            }
        }
    }
}
// ---------------------------------------------------------------------------
// Native methods / properties
// ---------------------------------------------------------------------------

fn make_kag_state(vm: &mut Vm, this: ObjId, exb: bool) -> KagState {
    let mut st = KagState::default();
    st.exb_mode = exb;
    if exb {
        st.multi_line_tag_enabled = true;
    }
    st.owner = Some(this);
    st.ensure_dicts(vm);
    st
}

fn kag_construct(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = make_kag_state(vm, this, false);
    vm.native_state_mut::<KagParserSlot>(this)?.state = Some(st);
    Ok(Value::Void)
}

fn kag_construct_exb(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = make_kag_state(vm, this, true);
    vm.native_state_mut::<KagParserSlot>(this)?.state = Some(st);
    Ok(Value::Void)
}

fn kag_load_scenario(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = tjs2::ops::to_string(&arg(args, 0));
    with_state(vm, this, |vm, st| {
        load_scenario(vm, this, st, &name)?;
        Ok(Value::Void)
    })
}

fn kag_go_to_label(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = tjs2::ops::to_string(&arg(args, 0));
    with_state(vm, this, |_vm, st| {
        go_to_label(st, &name)?;
        Ok(Value::Void)
    })
}

fn kag_call_label(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = tjs2::ops::to_string(&arg(args, 0));
    with_state(vm, this, |_vm, st| {
        st.push_call_stack()?;
        go_to_label(st, &name)?;
        Ok(Value::Void)
    })
}

fn kag_get_next_tag(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| match get_next_tag(vm, this, st)? {
        Some(v) => Ok(v),
        None => Ok(Value::Void),
    })
}

fn kag_assign(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let src = arg(args, 0)
        .as_object()
        .ok_or_else(|| TjsThrow::error("Please specify KAGParser object."))?;
    if vm.native_state::<KagParserSlot>(src).is_err() {
        return Err(TjsThrow::error("Please specify KAGParser object."));
    }
    if src == this {
        return Ok(Value::Void);
    }
    with_state(vm, this, |vm, st| {
        let src_state = {
            let s = vm.native_state::<KagParserSlot>(src)?;
            s.state
                .clone()
                .ok_or_else(|| TjsThrow::error("KAGParser is busy"))?
        };
        // copy macros dictionary
        let dst_macros = st.macros.unwrap_or_else(|| new_dict(vm));
        st.macros = Some(dst_macros);
        if let Some(sm) = src_state.macros {
            dict_assign_from(vm, dst_macros, sm);
        }
        // copy param macros dictionary
        let dst_pm = st.param_macros.unwrap_or_else(|| new_dict(vm));
        st.param_macros = Some(dst_pm);
        if let Some(sp) = src_state.param_macros {
            dict_assign_from(vm, dst_pm, sp);
        }
        if st.exb_mode {
            let dst_am = st.attrib_name_macros.unwrap_or_else(|| new_dict(vm));
            st.attrib_name_macros = Some(dst_am);
            if let Some(sam) = src_state.attrib_name_macros {
                dict_assign_from(vm, dst_am, sam);
            }
        }
        // copy macro args
        st.clear_macro_args();
        for i in 0..src_state.macro_arg_stack_depth {
            let arg = ex_make_arg(vm);
            if let Some(src_arg) = src_state.macro_args.get(i).copied() {
                ex_arg_assign(vm, &arg, src_arg.dic, src_arg.names);
            }
            st.macro_args.push(arg);
        }
        st.macro_arg_stack_depth = src_state.macro_arg_stack_depth;
        st.macro_arg_stack_base = src_state.macro_arg_stack_base;
        st.call_stack = src_state.call_stack.clone();
        st.storage_name = src_state.storage_name.clone();
        st.storage_short_name = src_state.storage_short_name.clone();
        st.lines = src_state.lines.clone();
        st.label_aliases = src_state.label_aliases.clone();
        st.label_cache = src_state.label_cache.clone();
        st.label_cached = src_state.label_cached;
        st.cur_line = src_state.cur_line;
        st.cur_pos = src_state.cur_pos;
        st.cur_line_str = src_state.cur_line_str.clone();
        st.line_buffer = src_state.line_buffer.clone();
        st.line_buffer_using = src_state.line_buffer_using;
        st.cur_label = src_state.cur_label.clone();
        st.cur_page = src_state.cur_page.clone();
        st.tag_line = src_state.tag_line;
        st.debug_level = src_state.debug_level;
        st.ignore_cr = src_state.ignore_cr;
        st.recording_macro = src_state.recording_macro;
        st.recording_macro_str = src_state.recording_macro_str.clone();
        st.recording_macro_name = src_state.recording_macro_name.clone();
        st.exclude_level = src_state.exclude_level;
        st.if_level = src_state.if_level;
        st.exclude_level_stack = src_state.exclude_level_stack.clone();
        st.if_level_executed_stack = src_state.if_level_executed_stack.clone();
        Ok(Value::Void)
    })
}

fn kag_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| clear_all(vm, this, st).map(|_| Value::Void))
}

fn kag_store(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        let dic = new_dict(vm);
        // macros
        let macros_copy = new_dict(vm);
        if let Some(m) = st.macros {
            dict_assign_from(vm, macros_copy, m);
        }
        dset(vm, dic, "macros", Value::Object(macros_copy));
        // param macros
        let pm_copy = new_dict(vm);
        if let Some(pm) = st.param_macros {
            dict_assign_from(vm, pm_copy, pm);
        }
        dset(vm, dic, "paramMacros", Value::Object(pm_copy));
        if st.exb_mode {
            let am_copy = new_dict(vm);
            if let Some(am) = st.attrib_name_macros {
                dict_assign_from(vm, am_copy, am);
            }
            dset(vm, dic, "attribNameMacros", Value::Object(am_copy));
        }
        // macro args
        let mut margs = Vec::new();
        for i in 0..st.macro_arg_stack_depth {
            if let Some(src) = st.macro_args.get(i).copied() {
                margs.push(ex_args_save_array(vm, &src));
            } else {
                let empty = ex_make_arg(vm);
                margs.push(ex_args_save_array(vm, &empty));
            }
        }
        let margs_arr = tjs2::new_array(vm, margs);
        dset(vm, dic, "macroArgs", margs_arr);
        // call stack
        let mut frames = Vec::new();
        for f in &st.call_stack {
            let d = new_dict(vm);
            dset(vm, d, "storage", Value::string(f.storage.clone()));
            dset(vm, d, "label", Value::string(f.label.clone()));
            dset(vm, d, "offset", Value::Integer(f.offset));
            dset(
                vm,
                d,
                "orgLineStr",
                Value::string(String::from_utf8_lossy(&f.org_line_str).into_owned()),
            );
            dset(
                vm,
                d,
                "lineBuffer",
                Value::string(String::from_utf8_lossy(&f.line_buffer).into_owned()),
            );
            dset(vm, d, "pos", Value::Integer(f.pos));
            dset(vm, d, "lineBufferUsing", Value::Integer(if f.line_buffer_using { 1 } else { 0 }));
            dset(vm, d, "macroArgStackBase", Value::Integer(f.macro_arg_stack_base as i64));
            dset(vm, d, "macroArgStackDepth", Value::Integer(f.macro_arg_stack_depth as i64));
            dset(vm, d, "ExcludeLevel", Value::Integer(f.exclude_level));
            dset(vm, d, "IfLevel", Value::Integer(f.if_level));
            dset(
                vm,
                d,
                "ExcludeLevelStack",
                Value::string(KagState::store_int_stack(&f.exclude_level_stack)),
            );
            dset(
                vm,
                d,
                "IfLevelExecutedStack",
                Value::string(KagState::store_bool_stack(&f.if_level_executed_stack)),
            );
            frames.push(Value::Object(d));
        }
        let frames_arr = tjs2::new_array(vm, frames);
        dset(vm, dic, "callStack", frames_arr);
        dset(vm, dic, "storageName", Value::string(st.storage_name.clone()));
        dset(vm, dic, "storageShortName", Value::string(st.storage_short_name.clone()));
        dset(vm, dic, "curLine", Value::Integer(st.cur_line as i64));
        dset(vm, dic, "curPos", Value::Integer(st.cur_pos as i64));
        dset(
            vm,
            dic,
            "lineBuffer",
            Value::string(String::from_utf8_lossy(&st.line_buffer).into_owned()),
        );
        dset(vm, dic, "lineBufferUsing", Value::Integer(if st.line_buffer_using { 1 } else { 0 }));
        dset(vm, dic, "curLabel", Value::string(st.cur_label.clone()));
        dset(vm, dic, "ExcludeLevel", Value::Integer(st.exclude_level));
        dset(vm, dic, "IfLevel", Value::Integer(st.if_level));
        dset(
            vm,
            dic,
            "ExcludeLevelStack",
            Value::string(KagState::store_int_stack(&st.exclude_level_stack)),
        );
        dset(
            vm,
            dic,
            "IfLevelExecutedStack",
            Value::string(KagState::store_bool_stack(&st.if_level_executed_stack)),
        );
        dset(vm, dic, "macroArgStackBase", Value::Integer(st.macro_arg_stack_base as i64));
        dset(vm, dic, "macroArgStackDepth", Value::Integer(st.macro_arg_stack_depth as i64));
        Ok(Value::Object(dic))
    })
}

fn restore_state(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    dic: ObjId,
) -> Result<(), TjsThrow> {
    // macros
    let v = dget(vm, dic, "macros");
    if !v.is_void() {
        if let Some(sm) = v.as_object() {
            let dm = st.macros.unwrap_or_else(|| new_dict(vm));
            st.macros = Some(dm);
            dict_assign_from(vm, dm, sm);
        }
    }
    let v = dget(vm, dic, "paramMacros");
    if !v.is_void() {
        if let Some(sp) = v.as_object() {
            let dp = st.param_macros.unwrap_or_else(|| new_dict(vm));
            st.param_macros = Some(dp);
            dict_assign_from(vm, dp, sp);
        }
    }
    if st.exb_mode {
        let v = dget(vm, dic, "attribNameMacros");
        if !v.is_void() {
            if let Some(sam) = v.as_object() {
                let dam = st.attrib_name_macros.unwrap_or_else(|| new_dict(vm));
                st.attrib_name_macros = Some(dam);
                dict_assign_from(vm, dam, sam);
            }
        }
    }
    // macroArgs
    st.macro_arg_stack_depth = 0;
    let v = dget(vm, dic, "macroArgs");
    if !v.is_void() {
        if let Some(arr) = v.as_object() {
            let count = tjs2::ops::to_integer(&dget(vm, arr, "count")) as i64;
            st.clear_macro_args();
            let depth = dget(vm, dic, "macroArgStackDepth");
            if !depth.is_void() {
                st.macro_arg_stack_depth = tjs2::ops::to_integer(&depth).max(0) as usize;
            }
            for i in 0..count {
                if let Ok(Value::Object(src)) = vm.get_index(&Value::Object(arr), &Value::Integer(i)) {
                    let arg = ex_arg_from_save_array(vm, src);
                    st.macro_args.push(arg);
                } else {
                    let arg = ex_make_arg(vm);
                    st.macro_args.push(arg);
                }
            }
        }
    }
    if st.macro_arg_stack_depth != st.macro_args.len() {
        return Err(TjsThrow::error("Malformed savedata, data may damaged."));
    }
    st.macro_arg_stack_base = st.macro_args.len();
    // callStack
    let v = dget(vm, dic, "callStack");
    if !v.is_void() {
        if let Some(arr) = v.as_object() {
            let count = tjs2::ops::to_integer(&dget(vm, arr, "count")).max(0);
            st.call_stack.clear();
            for i in 0..count {
                let frame_val = vm.get_index(&Value::Object(arr), &Value::Integer(i));
                let fd = match frame_val {
                    Ok(Value::Object(d)) => d,
                    _ => continue,
                };
                let gf = |vm: &mut Vm, name: &str| -> Value { dget(vm, fd, name) };
                let storage = tjs2::ops::to_string(&gf(vm, "storage"));
                let label = tjs2::ops::to_string(&gf(vm, "label"));
                let offset = tjs2::ops::to_integer(&gf(vm, "offset"));
                let org_line_str = tjs2::ops::to_string(&gf(vm, "orgLineStr")).into_bytes();
                let line_buffer = tjs2::ops::to_string(&gf(vm, "lineBuffer")).into_bytes();
                let pos = tjs2::ops::to_integer(&gf(vm, "pos"));
                let line_buffer_using = variant_bool(&gf(vm, "lineBufferUsing"));
                let macro_arg_stack_base =
                    tjs2::ops::to_integer(&gf(vm, "macroArgStackBase")).max(0) as usize;
                let macro_arg_stack_depth =
                    tjs2::ops::to_integer(&gf(vm, "macroArgStackDepth")).max(0) as usize;
                let exclude_level = tjs2::ops::to_integer(&gf(vm, "ExcludeLevel"));
                let if_level = tjs2::ops::to_integer(&gf(vm, "IfLevel"));
                let els = tjs2::ops::to_string(&gf(vm, "ExcludeLevelStack"));
                let ifs = tjs2::ops::to_string(&gf(vm, "IfLevelExecutedStack"));
                st.call_stack.push(CallFrame {
                    storage,
                    label,
                    offset,
                    org_line_str,
                    line_buffer,
                    pos,
                    line_buffer_using,
                    macro_arg_stack_base,
                    macro_arg_stack_depth,
                    exclude_level_stack: KagState::restore_int_stack(&els),
                    exclude_level,
                    if_level_executed_stack: KagState::restore_bool_stack(&ifs),
                    if_level,
                });
            }
        }
    }
    // storageName / short / curLabel
    let v = dget(vm, dic, "storageName");
    if !v.is_void() {
        st.storage_name = tjs2::ops::to_string(&v);
    }
    let v = dget(vm, dic, "storageShortName");
    if !v.is_void() {
        st.storage_short_name = tjs2::ops::to_string(&v);
    }
    let v = dget(vm, dic, "curLabel");
    if !v.is_void() {
        st.cur_label = tjs2::ops::to_string(&v);
    }
    let storage = st.storage_name.clone();
    let label = st.cur_label.clone();
    st.clear_buffer();
    load_scenario(vm, this, st, &storage)?;
    go_to_label(st, &label)?;
    // levels
    let v = dget(vm, dic, "ExcludeLevel");
    if !v.is_void() {
        st.exclude_level = tjs2::ops::to_integer(&v);
    }
    let v = dget(vm, dic, "IfLevel");
    if !v.is_void() {
        st.if_level = tjs2::ops::to_integer(&v);
    }
    let v = dget(vm, dic, "ExcludeLevelStack");
    if !v.is_void() {
        let s = tjs2::ops::to_string(&v);
        st.exclude_level_stack = KagState::restore_int_stack(&s);
    }
    let v = dget(vm, dic, "IfLevelExecutedStack");
    if !v.is_void() {
        let s = tjs2::ops::to_string(&v);
        st.if_level_executed_stack = KagState::restore_bool_stack(&s);
    }
    let v = dget(vm, dic, "macroArgStackBase");
    if !v.is_void() {
        st.macro_arg_stack_base = tjs2::ops::to_integer(&v).max(0) as usize;
    }
    Ok(())
}

fn kag_restore(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dic = arg(args, 0)
        .as_object()
        .ok_or_else(|| TjsThrow::error("restore requires a dictionary"))?;
    with_state(vm, this, |vm, st| {
        restore_state(vm, this, st, dic)?;
        Ok(Value::Void)
    })
}

fn kag_clear_call_stack(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        st.clear_call_stack();
        Ok(Value::Void)
    })
}

fn kag_pop_macro_args(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        st.pop_macro_args()?;
        Ok(Value::Void)
    })
}

fn kag_interrupt(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        st.interrupted = true;
        Ok(Value::Void)
    })
}

fn kag_reset_interrupt(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        st.interrupted = false;
        Ok(Value::Void)
    })
}

// ---- properties ----

fn kag_get_cur_line(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(st.cur_line as i64)))
}
fn kag_get_cur_pos(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(st.cur_pos as i64)))
}
fn kag_get_cur_line_str(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::string(
            String::from_utf8_lossy(&st.cur_line_str).into_owned(),
        ))
    })
}
fn kag_get_process_special_tags(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.process_special_tags { 1 } else { 0 }))
    })
}
fn kag_set_process_special_tags(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.process_special_tags = b;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_ignore_cr(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(if st.ignore_cr { 1 } else { 0 })))
}
fn kag_set_ignore_cr(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.ignore_cr = b;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_debug_level(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(st.debug_level)))
}
fn kag_set_debug_level(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    with_state(vm, this, |_vm, st| {
        st.debug_level = v;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_macros(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        Ok(Value::Object(st.macros.unwrap()))
    })
}
fn kag_get_param_macros(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        Ok(Value::Object(st.param_macros.unwrap()))
    })
}
fn kag_get_attrib_name_macros(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        if st.attrib_name_macros.is_none() {
            let id = new_dict(vm);
            st.attrib_name_macros = Some(id);
        }
        Ok(Value::Object(st.attrib_name_macros.unwrap()))
    })
}
fn kag_get_macro_params(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| match st.macro_top() {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    })
}
fn kag_get_call_stack_depth(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(st.call_stack.len() as i64)))
}
fn kag_get_cur_storage(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::string(st.storage_name.clone())))
}
fn kag_set_cur_storage(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let name = tjs2::ops::to_string(&val);
    with_state(vm, this, |vm, st| {
        load_scenario(vm, this, st, &name)?;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_cur_label(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::string(st.cur_label.clone())))
}
fn kag_get_multi_line(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.multi_line_tag_enabled { 1 } else { 0 }))
    })
}
fn kag_set_multi_line(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.multi_line_tag_enabled = b;
        Ok(Value::Void)
    })?;
    Ok(())
}

native_class! {
    class KagParserExImpl: KAGPARSER_EX_CLASS {
        name: "KAGParserEx";
        state: KagParserSlot;
        construct: kag_construct;
        members: {
            (method "finalize" => kag_noop),
            (method "loadScenario" => kag_load_scenario),
            (method "goToLabel" => kag_go_to_label),
            (method "callLabel" => kag_call_label),
            (method "getNextTag" => kag_get_next_tag),
            (method "assign" => kag_assign),
            (method "clear" => kag_clear),
            (method "store" => kag_store),
            (method "restore" => kag_restore),
            (method "clearCallStack" => kag_clear_call_stack),
            (method "popMacroArgs" => kag_pop_macro_args),
            (method "interrupt" => kag_interrupt),
            (method "resetInterrupt" => kag_reset_interrupt),
            (getter "curLine" => kag_get_cur_line),
            (getter "curPos" => kag_get_cur_pos),
            (getter "curLineStr" => kag_get_cur_line_str),
            (getter "processSpecialTags" => kag_get_process_special_tags),
            (setter "processSpecialTags" => kag_set_process_special_tags),
            (getter "ignoreCR" => kag_get_ignore_cr),
            (setter "ignoreCR" => kag_set_ignore_cr),
            (getter "debugLevel" => kag_get_debug_level),
            (setter "debugLevel" => kag_set_debug_level),
            (getter "macros" => kag_get_macros),
            (getter "paramMacros" => kag_get_param_macros),
            (getter "macroParams" => kag_get_macro_params),
            (getter "mp" => kag_get_macro_params),
            (getter "callStackDepth" => kag_get_call_stack_depth),
            (getter "curStorage" => kag_get_cur_storage),
            (setter "curStorage" => kag_set_cur_storage),
            (getter "curLabel" => kag_get_cur_label),
            (getter "multiLineTagEnabled" => kag_get_multi_line),
            (setter "multiLineTagEnabled" => kag_set_multi_line),
        }
    }
}

native_class! {
    class KagParserExbImpl: KAGPARSER_EXB_CLASS {
        name: "KAGParserExb";
        state: KagParserSlot;
        construct: kag_construct_exb;
        members: {
            (method "finalize" => kag_noop),
            (method "loadScenario" => kag_load_scenario),
            (method "goToLabel" => kag_go_to_label),
            (method "callLabel" => kag_call_label),
            (method "getNextTag" => kag_get_next_tag),
            (method "assign" => kag_assign),
            (method "clear" => kag_clear),
            (method "store" => kag_store),
            (method "restore" => kag_restore),
            (method "clearCallStack" => kag_clear_call_stack),
            (method "popMacroArgs" => kag_pop_macro_args),
            (method "interrupt" => kag_interrupt),
            (method "resetInterrupt" => kag_reset_interrupt),
            (getter "curLine" => kag_get_cur_line),
            (getter "curPos" => kag_get_cur_pos),
            (getter "curLineStr" => kag_get_cur_line_str),
            (getter "processSpecialTags" => kag_get_process_special_tags),
            (setter "processSpecialTags" => kag_set_process_special_tags),
            (getter "ignoreCR" => kag_get_ignore_cr),
            (setter "ignoreCR" => kag_set_ignore_cr),
            (getter "debugLevel" => kag_get_debug_level),
            (setter "debugLevel" => kag_set_debug_level),
            (getter "macros" => kag_get_macros),
            (getter "paramMacros" => kag_get_param_macros),
            (getter "attribNameMacros" => kag_get_attrib_name_macros),
            (getter "macroParams" => kag_get_macro_params),
            (getter "mp" => kag_get_macro_params),
            (getter "callStackDepth" => kag_get_call_stack_depth),
            (getter "curStorage" => kag_get_cur_storage),
            (setter "curStorage" => kag_set_cur_storage),
            (getter "curLabel" => kag_get_cur_label),
            (getter "multiLineTagEnabled" => kag_get_multi_line),
            (setter "multiLineTagEnabled" => kag_set_multi_line),
        }
    }
}

fn kag_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}


// ---------------------------------------------------------------------------
// Plugin registration (KAGParserEx.dll replaces the global KAGParser class)
// ---------------------------------------------------------------------------

fn register_kagparserex(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.replace_global_class("KAGParser", &KAGPARSER_EX_CLASS)
}

pub static KAGPARSEREX_PLUGIN: PluginDef = PluginDef {
    name: "KAGParserEx.dll",
    register: register_kagparserex,
    unregister: None,
};

fn register_kagparserexb(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.replace_global_class("KAGParser", &KAGPARSER_EXB_CLASS)
}

pub static KAGPARSEREXB_PLUGIN: PluginDef = PluginDef {
    name: "KAGParserExb.dll",
    register: register_kagparserexb,
    unregister: None,
};
