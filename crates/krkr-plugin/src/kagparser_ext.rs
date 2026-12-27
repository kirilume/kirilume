//! Standalone `ExtKAGParser` class — independent Rust port of
//! `engine/krkr/src/plugins/ExtKAGParser/ExtKAGParser.hpp/.cpp` plus its
//! `TJSDic`/`TJSAry` helper semantics.
//!
//! ExtKAGParser has its own parser state machine and extensions (while loops,
//! local variables, numeric macro arguments, `[&emb]`, multi-line tags, NP
//! insertion, fuzzy return, save format); it never shares state or parsing
//! paths with the built-in `KAGParser` or with `KAGParserEx`.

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
struct WhileFrame {
    storage: String,
    label: String,
    offset: i64,
    org_line_str: Vec<u8>,
    line_buffer: Vec<u8>,
    pos: i64,
    line_buffer_using: bool,
    exclude_level: i64,
    if_level: i64,
    while_level_exp: String,
    while_level_each: String,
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
    while_stack_depth: usize,
    local_variables_count: i64,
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
            if let Some(id) = st.macros {
                out.push(id);
            }
            if let Some(id) = st.param_macros {
                out.push(id);
            }
            if let Some(id) = st.local_variables {
                out.push(id);
            }
            out.extend(st.macro_args.iter().copied());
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
    macros: Option<ObjId>,
    param_macros: Option<ObjId>,
    local_variables: Option<ObjId>,
    while_stack: Vec<WhileFrame>,
    while_level_exp: String,
    while_level_each: String,
    enable_np: bool,
    fuzzy_return: bool,
    return_error_storage: String,
    numeric_macro_arguments_enabled: bool,
    macro_args: Vec<ObjId>,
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
}

impl Default for KagState {
    fn default() -> Self {
        KagState {
            owner: None,
            dic_obj: None,
            macros: None,
            param_macros: None,
            local_variables: None,
            while_stack: Vec::new(),
            while_level_exp: String::new(),
            while_level_each: String::new(),
            enable_np: false,
            fuzzy_return: false,
            return_error_storage: String::new(),
            numeric_macro_arguments_enabled: false,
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

fn tjs_array_obj(vm: &mut Vm) -> ObjId {
    tjs2::new_array(vm, Vec::new())
        .as_object()
        .unwrap_or_else(|| vm.alloc_obj(tjs2::ScriptObject::plain()))
}

fn array_count(vm: &mut Vm, arr: ObjId) -> i64 {
    tjs2::ops::to_integer(&dget(vm, arr, "count"))
}

fn array_set_count(vm: &mut Vm, arr: ObjId, count: i64) {
    let _ = vm.set_property(arr, "count", Value::Integer(count.max(0)));
}

fn array_push(vm: &mut Vm, arr: ObjId, val: Value) {
    let idx = array_count(vm, arr);
    let _ = vm.set_index(&Value::Object(arr), &Value::Integer(idx), val);
}

fn array_get(vm: &mut Vm, arr: ObjId, idx: i64) -> Value {
    vm.get_index(&Value::Object(arr), &Value::Integer(idx))
        .unwrap_or(Value::Void)
}

fn array_set(vm: &mut Vm, arr: ObjId, idx: i64, val: Value) {
    let _ = vm.set_index(&Value::Object(arr), &Value::Integer(idx), val);
}

fn array_clear(vm: &mut Vm, arr: ObjId) {
    array_set_count(vm, arr, 0);
}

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

/// Shallow dictionary merge (tTJSDic::AddDic).
fn dict_merge_from(vm: &mut Vm, dst: ObjId, src: ObjId) {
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
        for (k, v) in entries {
            o.props.insert(k, tjs2::PropSlot::Data(v));
        }
    }
}

/// tTJSDic::GetKeys(): keys of a dictionary through Array.assign (alternating
/// key/value pairs, then take even indices).
fn dict_keys_sorted(vm: &mut Vm, dic: ObjId) -> Vec<String> {
    let mut keys: Vec<String> = match vm.arena.get(dic) {
        Some(o) => o
            .props
            .iter()
            .filter_map(|(k, slot)| match slot {
                tjs2::PropSlot::Data(_) => Some(k.clone()),
                _ => None,
            })
            .collect(),
        None => Vec::new(),
    };
    keys.sort();
    keys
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
        if self.macros.is_none() {
            self.macros = Some(new_dict(vm));
        }
        if self.param_macros.is_none() {
            self.param_macros = Some(new_dict(vm));
        }
        if self.local_variables.is_none() {
            let arr = tjs_array_obj(vm);
            let d = new_dict(vm);
            array_push(vm, arr, Value::Object(d));
            self.local_variables = Some(arr);
        }
    }

    fn clear_local_variables(&mut self, vm: &mut Vm) {
        self.ensure_dicts(vm);
        if let Some(lv) = self.local_variables {
            array_clear(vm, lv);
            let d = new_dict(vm);
            array_push(vm, lv, Value::Object(d));
        }
    }

    fn local_vars_size(&self, vm: &mut Vm) -> i64 {
        match self.local_variables {
            Some(lv) => array_count(vm, lv),
            None => 0,
        }
    }

    fn break_condition_and_macro(&mut self, vm: &mut Vm) -> Result<(), TjsThrow> {
        self.pop_local_variables_before_latest_call_stack(vm)?;
        self.clear_while_stack_to_latest_call_stack()?;
        self.while_level_exp.clear();
        self.while_level_each.clear();
        self.recording_macro = false;
        self.exclude_level = -1;
        self.exclude_level_stack.clear();
        self.if_level_executed_stack.clear();
        self.if_level = 0;
        self.macro_arg_stack_depth = self.macro_arg_stack_base;
        Ok(())
    }

    fn push_while_stack(&mut self) -> Result<(), TjsThrow> {
        let (labelline, labelname) = self.find_nearest_label(self.cur_line as i64)?;
        let labelline = if labelline < 0 { 0 } else { labelline };
        let curline_content = if self.cur_line < self.lines.len() {
            self.lines[self.cur_line].clone()
        } else {
            Vec::new()
        };
        self.while_stack.push(WhileFrame {
            storage: self.storage_name.clone(),
            label: labelname,
            offset: self.cur_line as i64 - labelline,
            org_line_str: curline_content,
            line_buffer: self.line_buffer.clone(),
            pos: self.cur_pos as i64,
            line_buffer_using: self.line_buffer_using,
            exclude_level: self.exclude_level,
            if_level: self.if_level,
            while_level_exp: self.while_level_exp.clone(),
            while_level_each: self.while_level_each.clone(),
        });
        Ok(())
    }

    fn pop_while_stack(&mut self, loop_again: bool) -> Result<(), TjsThrow> {
        if self.while_stack.is_empty()
            || (!self.call_stack.is_empty()
                && self.call_stack.last().unwrap().while_stack_depth >= self.while_stack.len())
        {
            return Err(TjsThrow::error(
                "endwhile/continue/break tag does not match while tag",
            ));
        }
        let data = self.while_stack.last().unwrap().clone();
        if loop_again && !self.lines.is_empty() {
            if data.label.is_empty() {
                self.cur_line = 0;
            } else {
                self.ensure_label_cache()?;
                let line = self
                    .label_cache
                    .get(&data.label)
                    .map(|e| e.0)
                    .ok_or_else(|| {
                        TjsThrow::error(format!(
                            "Label {} not found in scenario file {}.",
                            data.label, self.storage_name
                        ))
                    })?;
                self.cur_line = line;
            }
            let nc = self.cur_line as i64 + data.offset;
            if nc > self.lines.len() as i64 {
                return Err(TjsThrow::error(
                    "endwhile/continue/break tag does not match while tag",
                ));
            }
            self.cur_line = nc.max(0) as usize;
            if self.cur_line < self.lines.len()
                && self.lines[self.cur_line] != data.org_line_str
            {
                return Err(TjsThrow::error(
                    "Lost while return position due to the scenario file changed.",
                ));
            }
            if data.line_buffer_using {
                self.line_buffer = data.line_buffer.clone();
                self.cur_line_str = data.line_buffer.clone();
                self.line_buffer_using = true;
            } else if self.cur_line < self.lines.len() {
                self.cur_line_str = self.lines[self.cur_line].clone();
                self.line_buffer_using = false;
            }
            self.cur_pos = data.pos.max(0) as usize;
        }
        self.if_level = data.if_level;
        self.exclude_level = data.exclude_level;
        self.while_level_exp = data.while_level_exp;
        self.while_level_each = data.while_level_each;
        self.while_stack.pop();
        Ok(())
    }

    fn clear_while_stack(&mut self) {
        self.while_stack.clear();
        self.while_level_exp.clear();
        self.while_level_each.clear();
    }

    fn clear_while_stack_to_latest_call_stack(&mut self) -> Result<(), TjsThrow> {
        if self.call_stack.is_empty() {
            self.clear_while_stack();
            return Ok(());
        }
        let depth = self.call_stack.last().unwrap().while_stack_depth;
        if depth > self.while_stack.len() {
            return Err(TjsThrow::error(format!(
                "WhileStack: saveddepth = {}, size = {}",
                depth,
                self.while_stack.len()
            )));
        }
        while self.while_stack.len() > depth {
            self.pop_while_stack(false)?;
        }
        Ok(())
    }

    fn push_local_variables(
        &mut self,
        vm: &mut Vm,
        this: ObjId,
        copyvar: Value,
        dicobj: ObjId,
    ) -> Result<(), TjsThrow> {
        self.ensure_dicts(vm);
        let lv = self.local_variables.unwrap();
        let copy = if copyvar.is_void() {
            false
        } else {
            let exp = tjs2::ops::to_string(&copyvar);
            let owner = owner_of(self, this);
            let v = eval_exp_sync(vm, this, self, owner, &exp)?;
            variant_bool(&v)
        };
        let newdic = if copy {
            let size = array_count(vm, lv);
            let d = new_dict(vm);
            if size > 0 {
                if let Some(last) = array_get(vm, lv, size - 1).as_object() {
                    dict_assign_from(vm, d, last);
                }
            }
            d
        } else {
            new_dict(vm)
        };
        array_push(vm, lv, Value::Object(newdic));
        dict_merge_from(vm, newdic, dicobj);
        Ok(())
    }

    fn pop_local_variables(&mut self, vm: &mut Vm) -> Result<(), TjsThrow> {
        let lv = match self.local_variables {
            Some(lv) => lv,
            None => return Err(TjsThrow::error("local variables underflow")),
        };
        let size = array_count(vm, lv);
        if size == 0
            || (!self.call_stack.is_empty()
                && self.call_stack.last().unwrap().local_variables_count >= size)
        {
            return Err(TjsThrow::error(
                "poplocalvar tag does not match pushlocalvar tag",
            ));
        }
        array_set_count(vm, lv, size - 1);
        Ok(())
    }

    fn pop_local_variables_before_latest_call_stack(
        &mut self,
        vm: &mut Vm,
    ) -> Result<(), TjsThrow> {
        let mut count = 1i64;
        if let Some(frame) = self.call_stack.last() {
            count = frame.local_variables_count;
        }
        let size = self.local_vars_size(vm);
        if count > size {
            return Err(TjsThrow::error(format!(
                "LocalVariables: savedsize = {}, size = {}",
                count, size
            )));
        }
        while self.local_vars_size(vm) > count {
            self.pop_local_variables(vm)?;
        }
        Ok(())
    }

    fn copy_dic_to_current_local_variables(
        &mut self,
        vm: &mut Vm,
        dic: ObjId,
    ) -> Result<(), TjsThrow> {
        self.ensure_dicts(vm);
        let lv = self.local_variables.unwrap();
        let size = array_count(vm, lv);
        if size <= 0 {
            return Err(TjsThrow::error("local variables underflow"));
        }
        let last = array_get(vm, lv, size - 1)
            .as_object()
            .ok_or_else(|| TjsThrow::error("local variables underflow"))?;
        dict_merge_from(vm, last, dic);
        Ok(())
    }

    fn clear_buffer(&mut self, vm: &mut Vm) -> Result<(), TjsThrow> {
        self.break_condition_and_macro(vm)?;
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
        Ok(())
    }

    fn rewind(&mut self, vm: &mut Vm) -> Result<(), TjsThrow> {
        self.cur_line = 0;
        self.cur_pos = 0;
        self.cur_line_str = self.lines.first().cloned().unwrap_or_default();
        self.line_buffer_using = false;
        self.break_condition_and_macro(vm)
    }

    fn ensure_label_cache(&mut self) -> Result<(), TjsThrow> {
        if self.label_cached {
            return Ok(());
        }
        let n = self.lines.len();
        let mut aliases = vec![String::new(); n];
        let mut cache: HashMap<String, (usize, i64)> = HashMap::new();
        let mut prev = String::new();
        let mut out_of_iscript = true;
        for i in 0..n {
            let line = self.lines[i].clone();
            if line.first() == Some(&b'[') || line.first() == Some(&b'@') {
                if is_script_start(&line) {
                    out_of_iscript = false;
                    continue;
                }
                if is_script_end(&line) {
                    out_of_iscript = true;
                    continue;
                }
            }
            if out_of_iscript && line.len() >= 2 && line[0] == b'*' {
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
            self.macro_args.get(self.macro_arg_stack_depth - 1).copied()
        }
    }

    fn push_macro_args(&mut self, vm: &mut Vm, args: ObjId) -> Result<(), TjsThrow> {
        let depth = self.macro_arg_stack_depth;
        let dsp = if self.macro_args.len() > depth {
            self.macro_args[depth]
        } else {
            if depth > self.macro_args.len() {
                return Err(TjsThrow::error("internal error"));
            }
            let d = new_dict(vm);
            self.macro_args.push(d);
            d
        };
        self.macro_arg_stack_depth += 1;
        dict_assign_from(vm, dsp, args);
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
        let mut out_of_iscript = true;
        let mut i = start - 1;
        while i >= 0 {
            let line = self.lines[i as usize].clone();
            if is_script_end(&line) {
                out_of_iscript = false;
                i -= 1;
                continue;
            }
            if is_script_start(&line) {
                out_of_iscript = true;
                i -= 1;
                continue;
            }
            if out_of_iscript && line.first() == Some(&b'*') {
                let label = self.label_aliases.get(i as usize).cloned().unwrap_or_default();
                return Ok((i, label));
            }
            i -= 1;
        }
        Ok((-1, String::new()))
    }

    fn push_call_stack(
        &mut self,
        vm: &mut Vm,
        this: ObjId,
        copyvar: Value,
        dicobj: ObjId,
    ) -> Result<(), TjsThrow> {
        let (raw_label, labelname) = self.find_nearest_label(self.cur_line as i64)?;
        let labelline = if raw_label < 0 { 0 } else { raw_label };
        let curline_content = if self.cur_line < self.lines.len() {
            self.lines[self.cur_line].clone()
        } else {
            Vec::new()
        };
        self.push_while_stack()?;
        self.push_local_variables(vm, this, copyvar, dicobj)?;
        let local_count = self.local_vars_size(vm);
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
            while_stack_depth: self.while_stack.len(),
            local_variables_count: local_count,
        });
        self.macro_arg_stack_base = self.macro_arg_stack_depth;
        Ok(())
    }

    fn clear_call_stack(&mut self, vm: &mut Vm) {
        self.call_stack.clear();
        self.macro_arg_stack_base = 0;
        self.macro_arg_stack_depth = 0;
        self.clear_while_stack();
        self.clear_local_variables(vm);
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
    }
    if ldelim == 0 {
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
    st.break_condition_and_macro(vm)?;
    if st.storage_name == name {
        st.rewind(vm)?;
    } else {
        st.clear_buffer(vm)?;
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
        st.rewind(vm)?;
        st.storage_name = name.to_string();
        st.storage_short_name =
            krkr_core::filesystem::storage::StorageManager::extract_storage_name(name);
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

fn go_to_label(vm: &mut Vm, st: &mut KagState, name: &str) -> Result<(), TjsThrow> {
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
    st.break_condition_and_macro(vm)?;
    Ok(())
}

fn go_to_storage_and_label(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    storage: &str,
    label: &str,
) -> Result<(), TjsThrow> {
    if storage.is_empty() && label.is_empty() {
        return Err(TjsThrow::error(
            "call/jump tag does not specify either storage or label",
        ));
    }
    if !storage.is_empty() {
        load_scenario(vm, this, st, storage)?;
    }
    if !label.is_empty() {
        go_to_label(vm, st, label)?;
    }
    Ok(())
}

fn clear_all(vm: &mut Vm, this: ObjId, st: &mut KagState) -> Result<(), TjsThrow> {
    let _ = this;
    st.clear_buffer(vm)?;
    st.clear_macro_args();
    st.clear_call_stack(vm);
    st.clear_while_stack();
    st.clear_local_variables(vm);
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
    if st.cur_line >= st.lines.len() {
        return Ok(false);
    }
    loop {
        if st.cur_line >= st.lines.len() {
            break;
        }
        let line = st.lines[st.cur_line].clone();
        if line.first() == Some(&b';') {
            st.cur_line += 1;
            continue;
        }
        if line.first() == Some(&b'*') {
            if st.recording_macro {
                return Err(TjsThrow::error("Label can not be written in macro."));
            }
            if st.if_level > 0 {
                return Err(TjsThrow::error(format!(
                    "Label {} is in if/ignore/while/pushlocalvar scope.",
                    String::from_utf8_lossy(&line)
                )));
            }
            let lv_size = st.local_vars_size(vm);
            let scope_ok = if st.call_stack.is_empty() {
                lv_size == 1
            } else {
                lv_size == st.call_stack.last().unwrap().local_variables_count
            };
            if !scope_ok {
                return Err(TjsThrow::error(format!(
                    "Label {} is in if/ignore/while/pushlocalvar scope.",
                    String::from_utf8_lossy(&line)
                )));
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
            let mut script = String::new();
            st.cur_line += 1;
            let script_start = st.cur_line;
            while st.cur_line < st.lines.len() {
                let p = st.lines[st.cur_line].clone();
                if is_script_end(&p) {
                    break;
                }
                if st.recording_macro {
                    let s = String::from_utf8_lossy(&p);
                    for ch in s.chars() {
                        if ch == '\x60' || ch == '\'' {
                            script.push('\x60');
                        }
                        script.push(ch);
                    }
                    script.push_str("\x60\r\x60\n");
                } else if st.exclude_level == -1 {
                    script.push_str(&String::from_utf8_lossy(&p));
                    script.push_str("\r\n");
                }
                st.cur_line += 1;
            }
            if st.cur_line >= st.lines.len() {
                return Err(TjsThrow::error(
                    "Matched [endscript] or @endscript not found.",
                ));
            }
            if st.recording_macro {
                st.line_buffer = format!("[eval exp='{}']", script).into_bytes();
                st.line_buffer_using = true;
                st.cur_line_str = st.line_buffer.clone();
                return Ok(true);
            } else if st.exclude_level == -1 {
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

fn can_return(st: &mut KagState, data: &CallFrame) -> bool {
    if st.cur_line == st.lines.len()
        || (st.cur_line < st.lines.len() && data.org_line_str == st.lines[st.cur_line])
    {
        return true;
    }
    if !st.fuzzy_return {
        return false;
    }
    for i in 1..=10usize {
        if st.cur_line + i < st.lines.len()
            && data.org_line_str == st.lines[st.cur_line + i]
        {
            st.cur_line += i;
            return true;
        }
    }
    for i in 1..=10usize {
        if st.cur_line >= i && data.org_line_str == st.lines[st.cur_line - i] {
            st.cur_line -= i;
            return true;
        }
    }
    false
}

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
    st.pop_local_variables_before_latest_call_stack(vm)?;
    st.clear_while_stack_to_latest_call_stack()?;
    if !storage.is_empty() || !label.is_empty() {
        go_to_storage_and_label(vm, this, st, storage, label)?;
    } else {
        load_scenario(vm, this, st, &data.storage)?;
        if !data.label.is_empty() {
            go_to_label(vm, st, &data.label)?;
        }
        let nc = st.cur_line as i64 + data.offset;
        if nc > st.lines.len() as i64 {
            return Err(TjsThrow::error(
                "Lost return position due to the scenario file changed.",
            ));
        }
        st.cur_line = nc.max(0) as usize;
        if !can_return(st, &data) {
            if st.return_error_storage.is_empty() {
                return Err(TjsThrow::error(
                    "Lost return position due to the scenario file changed.",
                ));
            }
            let res = st.return_error_storage.clone();
            load_scenario(vm, this, st, &res)?;
            return Ok(());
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
    st.pop_while_stack(false)?;
    st.pop_local_variables(vm)?;
    if !storage.is_empty() || !label.is_empty() {
        st.break_condition_and_macro(vm)?;
    }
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
}

fn tag_kind(name: &str) -> TagKind {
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
        _ => TagKind::Other,
    }
}

/// Returns `Ok(None)` when there are no more tags (`void` in TJS).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtTagKind {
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
    While,
    Endwhile,
    Break,
    Continue,
    Spemb,
    Localvar,
    Pushlocalvar,
    Poplocalvar,
    Pmacro,
}

fn ext_tag_kind(name: &str, process_special_tags: bool) -> ExtTagKind {
    if !process_special_tags {
        return ExtTagKind::Other;
    }
    if name.starts_with('&') {
        return ExtTagKind::Spemb;
    }
    match name {
        "if" => ExtTagKind::If,
        "ignore" => ExtTagKind::Ignore,
        "endif" => ExtTagKind::Endif,
        "endignore" => ExtTagKind::Endignore,
        "else" => ExtTagKind::Else,
        "elsif" => ExtTagKind::Elsif,
        "emb" => ExtTagKind::Emb,
        "macro" => ExtTagKind::Macro,
        "endmacro" => ExtTagKind::Endmacro,
        "macropop" => ExtTagKind::Macropop,
        "erasemacro" => ExtTagKind::Erasemacro,
        "jump" => ExtTagKind::Jump,
        "call" => ExtTagKind::Call,
        "return" => ExtTagKind::Return,
        "while" => ExtTagKind::While,
        "endwhile" => ExtTagKind::Endwhile,
        "break" => ExtTagKind::Break,
        "continue" => ExtTagKind::Continue,
        "localvar" => ExtTagKind::Localvar,
        "pushlocalvar" => ExtTagKind::Pushlocalvar,
        "poplocalvar" => ExtTagKind::Poplocalvar,
        "pmacro" => ExtTagKind::Pmacro,
        _ => ExtTagKind::Other,
    }
}

fn ext_skip_ws(st: &mut KagState) {
    while {
        let c = b_at(&st.cur_line_str, st.cur_pos);
        c != 0 && is_ws(c)
    } {
        st.cur_pos += 1;
    }
}

fn ext_get_tag_name(st: &mut KagState, ldelim: u8) -> Result<String, TjsThrow> {
    ext_skip_ws(st);
    if b_at(&st.cur_line_str, st.cur_pos) == 0 || b_at(&st.cur_line_str, st.cur_pos) == ldelim {
        return Err(syntax_error());
    }
    let start = st.cur_pos;
    while {
        let c = b_at(&st.cur_line_str, st.cur_pos);
        c != 0 && !is_ws(c) && c != ldelim
    } {
        st.cur_pos += 1;
    }
    if start == st.cur_pos {
        return Err(syntax_error());
    }
    let end = st.cur_pos.min(st.cur_line_str.len());
    Ok(String::from_utf8_lossy(&st.cur_line_str[start..end]).to_lowercase())
}

fn ext_get_attribute_name(st: &mut KagState, ldelim: u8) -> Result<String, TjsThrow> {
    ext_skip_ws(st);
    if b_at(&st.cur_line_str, st.cur_pos) == 0 || b_at(&st.cur_line_str, st.cur_pos) == ldelim {
        return Err(syntax_error());
    }
    let start = st.cur_pos;
    while {
        let c = b_at(&st.cur_line_str, st.cur_pos);
        c != 0 && !is_ws(c) && c != b'=' && c != ldelim
    } {
        st.cur_pos += 1;
    }
    let end = st.cur_pos.min(st.cur_line_str.len());
    Ok(String::from_utf8_lossy(&st.cur_line_str[start..end]).to_lowercase())
}

fn ext_get_attribute_value(st: &mut KagState, ldelim: u8) -> Result<String, TjsThrow> {
    ext_skip_ws(st);
    if b_at(&st.cur_line_str, st.cur_pos) == 0 || b_at(&st.cur_line_str, st.cur_pos) == ldelim {
        return Err(syntax_error());
    }
    let mut bytes: Vec<u8> = Vec::new();
    let mut ch = b_at(&st.cur_line_str, st.cur_pos);
    if ch == b'&' {
        bytes.push(ch);
        st.cur_pos += 1;
        ch = b_at(&st.cur_line_str, st.cur_pos);
    }
    let mut vdelim = 0u8;
    if ch == b'"' || ch == b'\'' {
        vdelim = ch;
        st.cur_pos += 1;
    }
    loop {
        let c = b_at(&st.cur_line_str, st.cur_pos);
        if c == 0 {
            break;
        }
        if vdelim != 0 {
            if c == vdelim {
                break;
            }
        } else if c == ldelim || is_ws(c) {
            break;
        }
        if c == b'\x60' {
            st.cur_pos += 1;
            if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                return Err(syntax_error());
            }
            bytes.push(b_at(&st.cur_line_str, st.cur_pos));
            st.cur_pos += 1;
            continue;
        }
        bytes.push(c);
        st.cur_pos += 1;
    }
    let cur = b_at(&st.cur_line_str, st.cur_pos);
    if (ldelim != 0 || (vdelim != 0 && cur != vdelim)) && cur == 0 {
        return Err(syntax_error());
    }
    if vdelim != 0 {
        st.cur_pos += 1;
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn ext_add_multi_line(st: &mut KagState) {
    let cur = st.cur_line_str.clone();
    let curlen = st.cur_pos.min(cur.len());
    let mut newbuf = Vec::new();
    newbuf.extend_from_slice(&cur[..curlen]);
    if st.cur_line < st.lines.len() {
        newbuf.extend_from_slice(&st.lines[st.cur_line]);
    }
    st.line_buffer = newbuf.clone();
    st.cur_line_str = newbuf;
    st.line_buffer_using = true;
}

fn ext_insert_embed(st: &mut KagState, tagstartpos: usize, exp: &str, ldelim: u8) {
    let mut newbuf = Vec::new();
    let len = st.cur_line_str.len();
    newbuf.extend_from_slice(&st.cur_line_str[..tagstartpos.min(len)]);
    for &b in exp.as_bytes() {
        if b == b'[' {
            newbuf.push(b'[');
            newbuf.push(b'[');
        } else {
            newbuf.push(b);
        }
    }
    newbuf.extend_from_slice(&st.cur_line_str[st.cur_pos.min(len)..]);
    if ldelim == 0 && !st.ignore_cr {
        newbuf.push(b'\\');
    }
    st.line_buffer = newbuf.clone();
    st.cur_line_str = newbuf;
    st.cur_pos = tagstartpos;
    st.line_buffer_using = true;
}

fn ext_insert_macro(
    vm: &mut Vm,
    st: &mut KagState,
    tagstartpos: usize,
    macrocontent: &str,
    ldelim: u8,
    dic: ObjId,
    macro_arg_array: &[String],
) -> Result<(), TjsThrow> {
    let mut newbuf = Vec::new();
    let len = st.cur_line_str.len();
    newbuf.extend_from_slice(&st.cur_line_str[..tagstartpos.min(len)]);
    newbuf.extend_from_slice(macrocontent.as_bytes());
    newbuf.extend_from_slice(&st.cur_line_str[st.cur_pos.min(len)..]);
    if ldelim == 0 && !st.ignore_cr {
        newbuf.push(b'\\');
    }
    st.line_buffer = newbuf.clone();
    if st.numeric_macro_arguments_enabled {
        for (i, arg) in macro_arg_array.iter().enumerate() {
            dset(vm, dic, &format!("{}", i + 1), Value::string(arg.clone()));
        }
    }
    st.push_macro_args(vm, dic)?;
    st.cur_line_str = newbuf;
    st.cur_pos = tagstartpos;
    st.line_buffer_using = true;
    Ok(())
}

fn ext_goto_tag_last(st: &mut KagState, ldelim: u8) {
    if ldelim == 0 {
        st.cur_line += 1;
        st.cur_pos = 0;
        st.line_buffer_using = false;
    }
}

fn get_next_tag(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
) -> Result<Option<Value>, TjsThrow> {
    st.ensure_dicts(vm);
    let dic = st.dic_obj.unwrap();
    'parse_start: loop {
        if let Some(o) = vm.arena.get_mut(dic) {
            o.props.clear();
        }
        if st.interrupted {
            st.interrupted = false;
            dset(vm, dic, "tagname", Value::string("interrupt"));
            return Ok(Some(Value::Object(dic)));
        }
        if st.lines.is_empty() || st.cur_line >= st.lines.len() {
            return Ok(None);
        }
        if !st.line_buffer_using && st.cur_pos == 0 {
            if !skip_comment_or_label(vm, this, st)? {
                return Ok(None);
            }
        }
        while b_at(&st.cur_line_str, st.cur_pos) == b'\t' {
            st.cur_pos += 1;
        }
        if b_at(&st.cur_line_str, st.cur_pos) == 0 {
            if st.ignore_cr {
                st.cur_line += 1;
                st.cur_pos = 0;
                st.line_buffer_using = false;
                continue 'parse_start;
            }
            if st.cur_pos >= 3
                && &st.cur_line_str[st.cur_pos - 3..st.cur_pos] == b"[p]"
            {
                st.cur_line += 1;
                st.cur_pos = 0;
                st.line_buffer_using = false;
                continue 'parse_start;
            }
            st.cur_line += 1;
            st.cur_pos = 0;
            st.line_buffer_using = false;
            if st.enable_np
                && st.cur_line < st.lines.len()
                && st.lines[st.cur_line].is_empty()
            {
                st.line_buffer_using = true;
                st.line_buffer = b"[np]\\".to_vec();
                st.cur_line_str = st.line_buffer.clone();
                continue 'parse_start;
            }
            if st.recording_macro {
                st.recording_macro_str.push_str("[r eol=true]");
                continue 'parse_start;
            }
            if st.exclude_level == -1 {
                dset(vm, dic, "tagname", Value::string("r"));
                dset(vm, dic, "eol", Value::string("true"));
                return Ok(Some(Value::Object(dic)));
            }
            continue 'parse_start;
        }

        if !st.ignore_cr
            && b_at(&st.cur_line_str, st.cur_pos) == b'\\'
            && b_at(&st.cur_line_str, st.cur_pos + 1) == 0
        {
            st.cur_line += 1;
            st.cur_pos = 0;
            st.line_buffer_using = false;
            continue 'parse_start;
        }

        let tagstartpos = st.cur_pos;
        let ldelim: u8;
        let cur_char = b_at(&st.cur_line_str, st.cur_pos);
        if !st.line_buffer_using && st.cur_pos == 0 && cur_char == b'@' {
            ldelim = 0;
        } else if cur_char == b'['
            && b_at(&st.cur_line_str, st.cur_pos + 1) != b'['
        {
            ldelim = b']';
        } else {
            // normal character
            let ch_len = utf8_char_len_at(&st.cur_line_str, st.cur_pos)
                .max(if cur_char == 0 { 0 } else { 1 });
            let seg_start = st.cur_pos;
            let seg_end = (seg_start + ch_len).min(st.cur_line_str.len());
            st.cur_pos += ch_len;
            if ch_len == 1 && cur_char == b'[' {
                st.cur_pos += 1;
            }
            if st.recording_macro {
                let seg = st.cur_line_str[seg_start.min(seg_end)..seg_end].to_vec();
                st.recording_macro_str
                    .push_str(&String::from_utf8_lossy(&seg));
                if ch_len == 1 && cur_char == b'[' {
                    st.recording_macro_str
                        .push_str(&String::from_utf8_lossy(&seg));
                }
                continue 'parse_start;
            }
            if st.exclude_level == -1 {
                dset(vm, dic, "tagname", Value::string("ch"));
                let text = String::from_utf8_lossy(
                    &st.cur_line_str[seg_start.min(seg_end)..seg_end],
                )
                .into_owned();
                dset(vm, dic, "text", Value::string(text));
                return Ok(Some(Value::Object(dic)));
            }
            continue 'parse_start;
        }

        st.cur_pos += 1;
        let mut condition = true;
        ext_skip_ws(st);
        let tagname = if b_at(&st.cur_line_str, st.cur_pos) != b'&' {
            ext_get_tag_name(st, ldelim)?
        } else {
            ext_get_attribute_value(st, ldelim)?
        };
        dset(vm, dic, "tagname", Value::string(tagname.clone()));
        let tagkind = ext_tag_kind(&tagname, st.process_special_tags);
        let mut macro_arg_array: Vec<String> = Vec::new();

        'attr: loop {
            ext_skip_ws(st);
            if b_at(&st.cur_line_str, st.cur_pos) == ldelim {
                if ldelim == b']' {
                    st.cur_pos += 1;
                }
                break 'attr;
            }
            if b_at(&st.cur_line_str, st.cur_pos) == b'\\' {
                if !st.multi_line_tag_enabled {
                    return Err(TjsThrow::error(
                        "multiple line tag is disabled",
                    ));
                }
                st.cur_line += 1;
                if st.cur_line >= st.lines.len() {
                    return Err(syntax_error());
                }
                ext_add_multi_line(st);
                continue 'attr;
            }
            if b_at(&st.cur_line_str, st.cur_pos) == 0 {
                return Err(syntax_error());
            }
            let attribname = ext_get_attribute_name(st, ldelim)?;
            ext_skip_ws(st);
            let mut value = String::from("true");
            if b_at(&st.cur_line_str, st.cur_pos) == b'=' {
                st.cur_pos += 1;
                value = ext_get_attribute_value(st, ldelim)?;
            } else {
                // parameter macro checked when '=' is omitted
                let pm = st.param_macros.unwrap();
                let pv = dget(vm, pm, &attribname);
                if let Some(pid) = pv.as_object() {
                    dict_merge_from(vm, dic, pid);
                    if st.numeric_macro_arguments_enabled {
                        for k in dict_keys_sorted(vm, pid) {
                            macro_arg_array.push(k);
                        }
                    }
                    continue 'attr;
                }
            }
            if st.recording_macro
                || (st.exclude_level != -1 && tagkind != ExtTagKind::Elsif)
            {
                continue 'attr;
            }
            let mut value_variant = Value::string(value.clone());
            if value.starts_with('&') {
                let owner = owner_of(st, this);
                let r = eval_exp_sync(vm, this, st, owner, &value[1..])?;
                value_variant = if r.is_void() {
                    Value::Void
                } else {
                    Value::string(tjs2::ops::to_string(&r))
                };
            } else if value.starts_with('%') {
                let top = st.macro_top().ok_or_else(|| {
                    TjsThrow::error(
                        "tag attribute '*' or arg=%val is specified outside macro",
                    )
                })?;
                let body = &value[1..];
                let (name, def) = match body.find('|') {
                    Some(i) => (&body[..i], Some(&body[i + 1..])),
                    None => (body, None),
                };
                let mut vv = vm
                    .get_prop_value(&Value::Object(top), name)
                    .unwrap_or(Value::Void);
                if vv.is_void() {
                    if let Some(d) = def {
                        vv = Value::string(d.to_string());
                    }
                }
                value_variant = vv;
            } else if value.starts_with('$') {
                let lv = st.local_variables.unwrap();
                let size = array_count(vm, lv);
                if size <= 0 {
                    return Err(TjsThrow::error("local variables underflow"));
                }
                let cur = array_get(vm, lv, size - 1)
                    .as_object()
                    .ok_or_else(|| TjsThrow::error("local variables underflow"))?;
                let body = &value[1..];
                let (name, def) = match body.find('|') {
                    Some(i) => (&body[..i], Some(&body[i + 1..])),
                    None => (body, None),
                };
                let mut vv = vm
                    .get_prop_value(&Value::Object(cur), name)
                    .unwrap_or(Value::Void);
                if vv.is_void() {
                    if let Some(d) = def {
                        vv = Value::string(d.to_string());
                    }
                }
                if !vv.is_void() {
                    vv = Value::string(tjs2::ops::to_string(&vv));
                }
                value_variant = vv;
            }
            if attribname == "cond" {
                let exp = tjs2::ops::to_string(&value_variant);
                let owner = owner_of(st, this);
                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                condition = variant_bool(&val);
                continue 'attr;
            }
            dset(vm, dic, &attribname, value_variant);
            if st.numeric_macro_arguments_enabled && tagkind == ExtTagKind::Other {
                macro_arg_array.push(attribname.clone());
            }
        }

        // tag ended
        if st.recording_macro
            && (tagkind != ExtTagKind::Endmacro || !condition)
        {
            let len = st.cur_line_str.len();
            if ldelim != 0 {
                let seg = &st.cur_line_str
                    [tagstartpos.min(len)..st.cur_pos.min(len)];
                st.recording_macro_str
                    .push_str(&String::from_utf8_lossy(seg));
            } else if st.cur_pos > tagstartpos {
                let seg = &st.cur_line_str
                    [(tagstartpos + 1).min(len)..st.cur_pos.min(len)];
                st.recording_macro_str.push('[');
                st.recording_macro_str
                    .push_str(&String::from_utf8_lossy(seg));
                st.recording_macro_str.push(']');
            }
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        }

        if tagkind == ExtTagKind::If || tagkind == ExtTagKind::Ignore {
            st.if_level += 1;
            st.if_level_executed_stack.push(false);
            st.exclude_level_stack.push(st.exclude_level);
            if st.exclude_level == -1 {
                let exp = tjs2::ops::to_string(&dget(vm, dic, "exp"));
                if exp.is_empty() {
                    return Err(syntax_error());
                }
                let owner = owner_of(st, this);
                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                let mut cond = variant_bool(&val);
                if tagkind == ExtTagKind::Ignore {
                    cond = !cond;
                }
                if let Some(last) = st.if_level_executed_stack.last_mut() {
                    *last = cond;
                }
                if !cond {
                    st.exclude_level = st.if_level;
                }
            }
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Elsif {
            if st.if_level_executed_stack.is_empty()
                || st.exclude_level_stack.is_empty()
                || st.if_level <= 0
            {
                return Err(TjsThrow::error(
                    "else, endif, endignore tag does not match if, ignore tag",
                ));
            }
            if *st.if_level_executed_stack.last().unwrap() {
                st.exclude_level = st.if_level;
            } else if st.if_level == st.exclude_level {
                let exp = tjs2::ops::to_string(&dget(vm, dic, "exp"));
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
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Else {
            if st.if_level_executed_stack.is_empty()
                || st.exclude_level_stack.is_empty()
                || st.if_level <= 0
            {
                return Err(TjsThrow::error(
                    "else, endif, endignore tag does not match if, ignore tag",
                ));
            }
            if *st.if_level_executed_stack.last().unwrap() {
                st.exclude_level = st.if_level;
            } else if st.if_level == st.exclude_level {
                if let Some(last) = st.if_level_executed_stack.last_mut() {
                    *last = true;
                }
                st.exclude_level = -1;
            }
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Endif || tagkind == ExtTagKind::Endignore {
            if st.if_level_executed_stack.is_empty()
                || st.exclude_level_stack.is_empty()
                || st.if_level <= 0
            {
                return Err(TjsThrow::error(
                    "else, endif, endignore tag does not match if, ignore tag",
                ));
            }
            st.exclude_level = st.exclude_level_stack.pop().unwrap();
            st.if_level_executed_stack.pop();
            st.if_level -= 1;
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        } else if tagkind == ExtTagKind::While {
            if ldelim == 0 {
                st.cur_line += 1;
                st.cur_pos = 0;
                st.line_buffer_using = false;
            }
            st.push_while_stack()?;
            st.if_level += 1;
            if st.exclude_level == -1 {
                let init = tjs2::ops::to_string(&dget(vm, dic, "init"));
                if !init.is_empty() {
                    let owner = owner_of(st, this);
                    let _ = eval_exp_sync(vm, this, st, owner, &init)?;
                }
                st.while_level_exp = tjs2::ops::to_string(&dget(vm, dic, "exp"));
                if st.while_level_exp.is_empty() {
                    return Err(syntax_error());
                }
                st.while_level_each = tjs2::ops::to_string(&dget(vm, dic, "each"));
                let owner = owner_of(st, this);
                let exp = st.while_level_exp.clone();
                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                if !variant_bool(&val) {
                    st.exclude_level = st.if_level;
                }
            }
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Endwhile {
            if st.while_stack.is_empty()
                || st.if_level - 1 != st.while_stack.last().unwrap().if_level
            {
                return Err(TjsThrow::error(
                    "endwhile/continue/break tag does not match while tag",
                ));
            }
            let mut cond = false;
            if st.exclude_level == -1 {
                let owner = owner_of(st, this);
                let each = st.while_level_each.clone();
                let _ = eval_exp_sync(vm, this, st, owner, &each)?;
                let exp = st.while_level_exp.clone();
                let val = eval_exp_sync(vm, this, st, owner, &exp)?;
                cond = variant_bool(&val);
            }
            if cond {
                let exp = st.while_level_exp.clone();
                let each = st.while_level_each.clone();
                st.pop_while_stack(true)?;
                st.push_while_stack()?;
                st.while_level_exp = exp;
                st.while_level_each = each;
                st.if_level += 1;
                continue 'parse_start;
            } else {
                st.pop_while_stack(false)?;
                ext_goto_tag_last(st, ldelim);
                continue 'parse_start;
            }
        }

        if !condition || st.exclude_level != -1 {
            ext_goto_tag_last(st, ldelim);
            continue 'parse_start;
        }

        let mut ismacro = false;
        let mut macrocontent = String::new();
        if let Some(macros) = st.macros {
            let mv = dget(vm, macros, &tagname);
            if !mv.is_void() {
                ismacro = true;
                macrocontent = tjs2::ops::to_string(&mv);
            }
        }

        if tagkind == ExtTagKind::Other && !ismacro {
            ext_goto_tag_last(st, ldelim);
            return Ok(Some(Value::Object(dic)));
        } else if tagkind == ExtTagKind::Emb || tagkind == ExtTagKind::Spemb {
            let exp = if tagkind == ExtTagKind::Emb {
                tjs2::ops::to_string(&dget(vm, dic, "exp"))
            } else {
                tagname.get(1..).unwrap_or("").to_string()
            };
            if exp.is_empty() {
                return Err(syntax_error());
            }
            let owner = owner_of(st, this);
            let val = eval_exp_sync(vm, this, st, owner, &exp)?;
            let s = tjs2::ops::to_string(&val);
            ext_insert_embed(st, tagstartpos, &s, ldelim);
            continue 'parse_start;
        } else if ismacro {
            ext_insert_macro(
                vm,
                st,
                tagstartpos,
                &macrocontent,
                ldelim,
                dic,
                &macro_arg_array,
            )?;
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Jump {
            let storage = tjs2::ops::to_string(&dget(vm, dic, "storage"));
            let target = tjs2::ops::to_string(&dget(vm, dic, "target"));
            let owner = owner_of(st, this);
            let mut process = true;
            if vm.has_member(owner, "onJump")? {
                let res = run_script(vm, this, st, |vm| {
                    vm.invoke_member(owner, "onJump", vec![Value::Object(dic)])
                })?;
                process = variant_bool(&res);
            }
            if process {
                go_to_storage_and_label(vm, this, st, &storage, &target)?;
                continue 'parse_start;
            }
        } else if tagkind == ExtTagKind::Call {
            let storage = tjs2::ops::to_string(&dget(vm, dic, "storage"));
            let target = tjs2::ops::to_string(&dget(vm, dic, "target"));
            let owner = owner_of(st, this);
            let mut process = true;
            if vm.has_member(owner, "onCall")? {
                let res = run_script(vm, this, st, |vm| {
                    vm.invoke_member(owner, "onCall", vec![Value::Object(dic)])
                })?;
                process = variant_bool(&res);
            }
            if process {
                if ldelim == 0 {
                    st.cur_line += 1;
                    st.cur_pos = 0;
                    st.line_buffer_using = false;
                }
                let copyvar = dget(vm, dic, "copyvar");
                st.push_call_stack(vm, this, copyvar, dic)?;
                go_to_storage_and_label(vm, this, st, &storage, &target)?;
                continue 'parse_start;
            }
        } else if tagkind == ExtTagKind::Return {
            let storage = tjs2::ops::to_string(&dget(vm, dic, "storage"));
            let target = tjs2::ops::to_string(&dget(vm, dic, "target"));
            let owner = owner_of(st, this);
            let mut process = true;
            if vm.has_member(owner, "onReturn")? {
                let res = run_script(vm, this, st, |vm| {
                    vm.invoke_member(owner, "onReturn", vec![Value::Object(dic)])
                })?;
                process = variant_bool(&res);
            }
            if process {
                pop_call_stack(vm, this, st, &storage, &target)?;
                continue 'parse_start;
            }
        } else if tagkind == ExtTagKind::Continue {
            if st.while_stack.is_empty()
                || st.if_level - 1 != st.while_stack.last().unwrap().if_level
            {
                return Err(TjsThrow::error(
                    "endwhile/continue/break tag does not match while tag",
                ));
            }
            let exp = st.while_level_exp.clone();
            let each = st.while_level_each.clone();
            st.pop_while_stack(true)?;
            st.push_while_stack()?;
            st.while_level_exp = exp.clone();
            st.while_level_each = each.clone();
            st.if_level += 1;
            let owner = owner_of(st, this);
            let _ = eval_exp_sync(vm, this, st, owner, &each)?;
            let val = eval_exp_sync(vm, this, st, owner, &exp)?;
            if !variant_bool(&val) {
                st.exclude_level = st.if_level;
            }
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Break {
            if st.while_stack.is_empty()
                || st.if_level - 1 != st.while_stack.last().unwrap().if_level
            {
                return Err(TjsThrow::error(
                    "endwhile/continue/break tag does not match while tag",
                ));
            }
            let exp = st.while_level_exp.clone();
            let each = st.while_level_each.clone();
            st.pop_while_stack(true)?;
            st.push_while_stack()?;
            st.while_level_exp = exp;
            st.while_level_each = each;
            st.if_level += 1;
            st.exclude_level = st.if_level;
            continue 'parse_start;
        } else if tagkind == ExtTagKind::Macro {
            let name = tjs2::ops::to_string(&dget(vm, dic, "name")).to_lowercase();
            st.recording_macro_name = name;
            if st.recording_macro_name.is_empty() {
                return Err(syntax_error());
            }
            st.recording_macro = true;
            st.recording_macro_str.clear();
            let keys = dict_keys_sorted(vm, dic);
            for key in keys {
                if key == "tagname" || key == "name" {
                    continue;
                }
                let mv = tjs2::ops::to_string(&dget(vm, dic, &key));
                let mv = mv.replace('\'', "\\'").replace('"', "\\\"");
                let first = key.as_bytes().first().copied().unwrap_or(0);
                if first >= 0x80 || !(first as char).is_ascii_digit() {
                    st.recording_macro_str.push_str(&format!(
                        "[eval exp=mp.{}='{}' cond=mp.{}===void]",
                        key, mv, key
                    ));
                } else {
                    st.recording_macro_str.push_str(&format!(
                        "[eval exp=\"mp['{}']='{}'\" cond=\"mp['{}']===void\"]",
                        key, mv, key
                    ));
                }
            }
        } else if tagkind == ExtTagKind::Endmacro {
            if !st.recording_macro {
                return Err(syntax_error());
            }
            st.recording_macro = false;
            st.recording_macro_str.push_str("[macropop]");
            let macros = st.macros.unwrap();
            let mname = st.recording_macro_name.clone();
            let mstr = st.recording_macro_str.clone();
            dset(vm, macros, &mname, Value::string(mstr));
        } else if tagkind == ExtTagKind::Macropop {
            st.pop_macro_args()?;
        } else if tagkind == ExtTagKind::Erasemacro {
            let mname = tjs2::ops::to_string(&dget(vm, dic, "name"));
            let macros = st.macros.unwrap();
            let deleted = if let Some(o) = vm.arena.get_mut(macros) {
                o.props.remove(&mname).is_some()
            } else {
                false
            };
            if !deleted {
                return Err(TjsThrow::error(format!("Unknown macro \"{}\"", mname)));
            }
        } else if tagkind == ExtTagKind::Pmacro {
            let p = new_dict(vm);
            dict_assign_from(vm, p, dic);
            let macroname = dget(vm, p, "name");
            if macroname.is_void() {
                return Err(syntax_error());
            }
            let mname = tjs2::ops::to_string(&macroname);
            if let Some(o) = vm.arena.get_mut(p) {
                o.props.remove("name");
                o.props.remove("tagname");
            }
            let pm = st.param_macros.unwrap();
            dset(vm, pm, &mname, Value::Object(p));
        } else if tagkind == ExtTagKind::Localvar {
            st.copy_dic_to_current_local_variables(vm, dic)?;
        } else if tagkind == ExtTagKind::Pushlocalvar {
            let copyvar = dget(vm, dic, "copyvar");
            st.push_local_variables(vm, this, copyvar, dic)?;
        } else if tagkind == ExtTagKind::Poplocalvar {
            st.pop_local_variables(vm)?;
        } else {
            return Err(syntax_error());
        }

        ext_goto_tag_last(st, ldelim);
    }
}

// ---------------------------------------------------------------------------
// Native methods / properties
// ---------------------------------------------------------------------------

fn kag_construct(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = KagState::default();
    st.owner = Some(this);
    st.ensure_dicts(vm);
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
    with_state(vm, this, |vm, st| {
        go_to_label(vm, st, &name)?;
        Ok(Value::Void)
    })
}

fn kag_call_label(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = tjs2::ops::to_string(&arg(args, 0));
    with_state(vm, this, |vm, st| {
        let tmp = new_dict(vm);
        st.push_call_stack(vm, this, Value::bool(false), tmp)?;
        go_to_label(vm, st, &name)?;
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
        st.ensure_dicts(vm);
        let dst_macros = st.macros.unwrap();
        if let Some(sm) = src_state.macros {
            dict_assign_from(vm, dst_macros, sm);
        }
        let dst_pm = st.param_macros.unwrap();
        if let Some(sp) = src_state.param_macros {
            dict_assign_from(vm, dst_pm, sp);
        }
        st.clear_macro_args();
        for i in 0..src_state.macro_arg_stack_depth {
            let d = new_dict(vm);
            if let Some(src_d) = src_state.macro_args.get(i).copied() {
                dict_assign_from(vm, d, src_d);
            }
            st.macro_args.push(d);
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
        st.enable_np = src_state.enable_np;
        st.fuzzy_return = src_state.fuzzy_return;
        st.return_error_storage = src_state.return_error_storage.clone();
        st.recording_macro = src_state.recording_macro;
        st.recording_macro_str = src_state.recording_macro_str.clone();
        st.recording_macro_name = src_state.recording_macro_name.clone();
        st.exclude_level = src_state.exclude_level;
        st.if_level = src_state.if_level;
        st.exclude_level_stack = src_state.exclude_level_stack.clone();
        st.if_level_executed_stack = src_state.if_level_executed_stack.clone();
        st.while_level_exp = src_state.while_level_exp.clone();
        st.while_level_each = src_state.while_level_each.clone();
        st.while_stack = src_state.while_stack.clone();
        // LocalVariables.Assign (shallow item copy)
        let dst_lv = st.local_variables.unwrap();
        array_clear(vm, dst_lv);
        if let Some(src_lv) = src_state.local_variables {
            let count = array_count(vm, src_lv);
            for i in 0..count {
                let item = array_get(vm, src_lv, i);
                array_push(vm, dst_lv, item);
            }
        }
        Ok(Value::Void)
    })
}

fn kag_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| clear_all(vm, this, st).map(|_| Value::Void))
}

fn kag_store(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        let dic = new_dict(vm);
        // LocalVariables
        let lv_new = tjs_array_obj(vm);
        dset(vm, dic, "LocalVariables", Value::Object(lv_new));
        let lv = st.local_variables.unwrap();
        tjs2::assign_struct(vm, lv_new, &Value::Object(lv))?;
        // paramMacros
        let pm_new = new_dict(vm);
        dset(vm, dic, "paramMacros", Value::Object(pm_new));
        let pm = st.param_macros.unwrap();
        tjs2::assign_struct(vm, pm_new, &Value::Object(pm))?;
        // macros
        let mac_new = new_dict(vm);
        dset(vm, dic, "macros", Value::Object(mac_new));
        let mac = st.macros.unwrap();
        tjs2::assign_struct(vm, mac_new, &Value::Object(mac))?;
        // macroArgs
        let mut margs = Vec::new();
        for i in 0..st.macro_arg_stack_depth {
            let d = new_dict(vm);
            if let Some(src) = st.macro_args.get(i).copied() {
                tjs2::assign_struct(vm, d, &Value::Object(src))?;
            }
            margs.push(Value::Object(d));
        }
        let margs_arr = tjs2::new_array(vm, margs);
        dset(vm, dic, "macroArgs", margs_arr);
        // callStack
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
            dset(
                vm,
                d,
                "lineBufferUsing",
                Value::Integer(if f.line_buffer_using { 1 } else { 0 }),
            );
            dset(
                vm,
                d,
                "macroArgStackBase",
                Value::Integer(f.macro_arg_stack_base as i64),
            );
            dset(
                vm,
                d,
                "macroArgStackDepth",
                Value::Integer(f.macro_arg_stack_depth as i64),
            );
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
            dset(
                vm,
                d,
                "WhileStackDepth",
                Value::Integer(f.while_stack_depth as i64),
            );
            dset(
                vm,
                d,
                "LocalVariablesCount",
                Value::Integer(f.local_variables_count),
            );
            frames.push(Value::Object(d));
        }
        let frames_arr = tjs2::new_array(vm, frames);
        dset(vm, dic, "callStack", frames_arr);
        dset(vm, dic, "storageName", Value::string(st.storage_name.clone()));
        dset(
            vm,
            dic,
            "storageShortName",
            Value::string(st.storage_short_name.clone()),
        );
        dset(vm, dic, "curLine", Value::Integer(st.cur_line as i64));
        dset(vm, dic, "curPos", Value::Integer(st.cur_pos as i64));
        dset(
            vm,
            dic,
            "lineBuffer",
            Value::string(String::from_utf8_lossy(&st.line_buffer).into_owned()),
        );
        dset(
            vm,
            dic,
            "lineBufferUsing",
            Value::Integer(if st.line_buffer_using { 1 } else { 0 }),
        );
        dset(vm, dic, "curLabel", Value::string(st.cur_label.clone()));
        dset(vm, dic, "IgnoreCR", Value::bool(st.ignore_cr));
        dset(vm, dic, "EnableNP", Value::bool(st.enable_np));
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
        dset(vm, dic, "WhileLevelExp", Value::string(st.while_level_exp.clone()));
        dset(vm, dic, "WhileLevelEach", Value::string(st.while_level_each.clone()));
        let mut wframes = Vec::new();
        for w in &st.while_stack {
            let d = new_dict(vm);
            dset(vm, d, "storage", Value::string(w.storage.clone()));
            dset(vm, d, "label", Value::string(w.label.clone()));
            dset(vm, d, "offset", Value::Integer(w.offset));
            dset(
                vm,
                d,
                "orgLineStr",
                Value::string(String::from_utf8_lossy(&w.org_line_str).into_owned()),
            );
            dset(
                vm,
                d,
                "lineBuffer",
                Value::string(String::from_utf8_lossy(&w.line_buffer).into_owned()),
            );
            dset(vm, d, "pos", Value::Integer(w.pos));
            dset(
                vm,
                d,
                "lineBufferUsing",
                Value::Integer(if w.line_buffer_using { 1 } else { 0 }),
            );
            dset(vm, d, "ExcludeLevel", Value::Integer(w.exclude_level));
            dset(vm, d, "IfLevel", Value::Integer(w.if_level));
            dset(
                vm,
                d,
                "WhileLevelExp",
                Value::string(w.while_level_exp.clone()),
            );
            dset(
                vm,
                d,
                "WhileLevelEach",
                Value::string(w.while_level_each.clone()),
            );
            wframes.push(Value::Object(d));
        }
        let wframes_arr = tjs2::new_array(vm, wframes);
        dset(vm, dic, "whileStack", wframes_arr);
        dset(
            vm,
            dic,
            "macroArgStackBase",
            Value::Integer(st.macro_arg_stack_base as i64),
        );
        dset(
            vm,
            dic,
            "macroArgStackDepth",
            Value::Integer(st.macro_arg_stack_depth as i64),
        );
        Ok(Value::Object(dic))
    })
}

fn restore_state(
    vm: &mut Vm,
    this: ObjId,
    st: &mut KagState,
    dic: ObjId,
) -> Result<(), TjsThrow> {
    st.ensure_dicts(vm);
    // LocalVariables
    let v = dget(vm, dic, "LocalVariables");
    if let Some(src) = v.as_object() {
        let lv = st.local_variables.unwrap();
        tjs2::assign_struct(vm, lv, &Value::Object(src))?;
    }
    // paramMacros
    let v = dget(vm, dic, "paramMacros");
    if let Some(src) = v.as_object() {
        let pm = st.param_macros.unwrap();
        tjs2::assign_struct(vm, pm, &Value::Object(src))?;
    }
    // macros
    let v = dget(vm, dic, "macros");
    if let Some(src) = v.as_object() {
        let mac = st.macros.unwrap();
        tjs2::assign_struct(vm, mac, &Value::Object(src))?;
    }
    // macroArgs
    st.macro_arg_stack_depth = 0;
    let v = dget(vm, dic, "macroArgs");
    if !v.is_void() {
        if let Some(arr) = v.as_object() {
            let count = array_count(vm, arr);
            st.clear_macro_args();
            let depth = dget(vm, dic, "macroArgStackDepth");
            if !depth.is_void() {
                st.macro_arg_stack_depth = tjs2::ops::to_integer(&depth).max(0) as usize;
            }
            for i in 0..count {
                let d = new_dict(vm);
                let item = array_get(vm, arr, i);
                if let Some(sid) = item.as_object() {
                    tjs2::assign_struct(vm, d, &Value::Object(sid))?;
                }
                st.macro_args.push(d);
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
            let count = array_count(vm, arr);
            st.call_stack.clear();
            for i in 0..count {
                let item = array_get(vm, arr, i);
                let Some(fd) = item.as_object() else { continue };
                let gf = |vm: &mut Vm, name: &str| -> Value { dget(vm, fd, name) };
                let storage = tjs2::ops::to_string(&gf(vm, "storage"));
                let label = tjs2::ops::to_string(&gf(vm, "label"));
                let offset = tjs2::ops::to_integer(&gf(vm, "offset"));
                let org_line_str = tjs2::ops::to_string(&gf(vm, "orgLineStr")).into_bytes();
                let line_buffer = tjs2::ops::to_string(&gf(vm, "lineBuffer")).into_bytes();
                let pos = tjs2::ops::to_integer(&gf(vm, "pos"));
                let line_buffer_using = tjs2::ops::to_integer(&gf(vm, "lineBufferUsing")) != 0;
                let macro_arg_stack_base =
                    tjs2::ops::to_integer(&gf(vm, "macroArgStackBase")).max(0) as usize;
                let macro_arg_stack_depth =
                    tjs2::ops::to_integer(&gf(vm, "macroArgStackDepth")).max(0) as usize;
                let exclude_level = tjs2::ops::to_integer(&gf(vm, "ExcludeLevel"));
                let if_level = tjs2::ops::to_integer(&gf(vm, "IfLevel"));
                let els = tjs2::ops::to_string(&gf(vm, "ExcludeLevelStack"));
                let ifs = tjs2::ops::to_string(&gf(vm, "IfLevelExecutedStack"));
                let while_stack_depth =
                    tjs2::ops::to_integer(&gf(vm, "WhileStackDepth")).max(0) as usize;
                let local_variables_count = tjs2::ops::to_integer(&gf(vm, "LocalVariablesCount"));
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
                    while_stack_depth,
                    local_variables_count,
                });
            }
        }
    }
    // storageName, storageShortName, curLabel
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
    // whileStack
    let v = dget(vm, dic, "whileStack");
    if !v.is_void() {
        if let Some(arr) = v.as_object() {
            let count = array_count(vm, arr);
            st.while_stack.clear();
            for i in 0..count {
                let item = array_get(vm, arr, i);
                let Some(fd) = item.as_object() else { continue };
                let gf = |vm: &mut Vm, name: &str| -> Value { dget(vm, fd, name) };
                let storage = tjs2::ops::to_string(&gf(vm, "storage"));
                let label = tjs2::ops::to_string(&gf(vm, "label"));
                let offset = tjs2::ops::to_integer(&gf(vm, "offset"));
                let org_line_str = tjs2::ops::to_string(&gf(vm, "orgLineStr")).into_bytes();
                let line_buffer = tjs2::ops::to_string(&gf(vm, "lineBuffer")).into_bytes();
                let pos = tjs2::ops::to_integer(&gf(vm, "pos"));
                let line_buffer_using = tjs2::ops::to_integer(&gf(vm, "lineBufferUsing")) != 0;
                let exclude_level = tjs2::ops::to_integer(&gf(vm, "ExcludeLevel"));
                let if_level = tjs2::ops::to_integer(&gf(vm, "IfLevel"));
                let while_level_exp = tjs2::ops::to_string(&gf(vm, "WhileLevelExp"));
                let while_level_each = tjs2::ops::to_string(&gf(vm, "WhileLevelEach"));
                st.while_stack.push(WhileFrame {
                    storage,
                    label,
                    offset,
                    org_line_str,
                    line_buffer,
                    pos,
                    line_buffer_using,
                    exclude_level,
                    if_level,
                    while_level_exp,
                    while_level_each,
                });
            }
        }
    }
    let v = dget(vm, dic, "WhileLevelExp");
    if !v.is_void() {
        st.while_level_exp = tjs2::ops::to_string(&v);
    }
    let v = dget(vm, dic, "WhileLevelEach");
    if !v.is_void() {
        st.while_level_each = tjs2::ops::to_string(&v);
    }
    // load scenario
    let storage = st.storage_name.clone();
    let label = st.cur_label.clone();
    st.clear_buffer(vm)?;
    load_scenario(vm, this, st, &storage)?;
    go_to_label(vm, st, &label)?;
    // IgnoreCR / EnableNP
    let val = dget(vm, dic, "IgnoreCR");
    st.ignore_cr = tjs2::ops::to_integer(&val) != 0;
    let val = dget(vm, dic, "EnableNP");
    st.enable_np = tjs2::ops::to_integer(&val) != 0;
    // ExcludeLevel / IfLevel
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
    with_state(vm, this, |vm, st| {
        st.clear_call_stack(vm);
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
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.ignore_cr { 1 } else { 0 }))
    })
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
fn kag_get_enable_np(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.enable_np { 1 } else { 0 }))
    })
}
fn kag_set_enable_np(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.enable_np = b;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_fuzzy_return(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.fuzzy_return { 1 } else { 0 }))
    })
}
fn kag_set_fuzzy_return(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.fuzzy_return = b;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_return_error_storage(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::string(st.return_error_storage.clone()))
    })
}
fn kag_set_return_error_storage(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    with_state(vm, this, |_vm, st| {
        st.return_error_storage = s;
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
fn kag_get_macro_params(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| match st.macro_top() {
        Some(id) => Ok(Value::Object(id)),
        None => Err(TjsThrow::error(
            "tag attribute '*' or arg=%val is specified outside macro",
        )),
    })
}
fn kag_get_call_stack_depth(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(st.call_stack.len() as i64))
    })
}
fn kag_get_cur_storage(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::string(st.storage_name.clone()))
    })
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
fn kag_get_numeric_macro_args(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(if st.numeric_macro_arguments_enabled {
            1
        } else {
            0
        }))
    })
}
fn kag_set_numeric_macro_args(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = variant_bool(&val);
    with_state(vm, this, |_vm, st| {
        st.numeric_macro_arguments_enabled = b;
        Ok(Value::Void)
    })?;
    Ok(())
}
fn kag_get_current_local_variables(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        let lv = st.local_variables.unwrap();
        let size = array_count(vm, lv);
        if size <= 0 {
            return Err(TjsThrow::error("index out of range"));
        }
        Ok(array_get(vm, lv, size - 1))
    })
}
fn kag_get_previous_local_variables(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        let lv = st.local_variables.unwrap();
        let size = array_count(vm, lv);
        if size < 2 {
            return Err(TjsThrow::error("index out of range"));
        }
        Ok(array_get(vm, lv, size - 2))
    })
}
fn kag_get_param_macros(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        Ok(Value::Object(st.param_macros.unwrap()))
    })
}
fn kag_get_if_level(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| Ok(Value::Integer(st.if_level)))
}
fn kag_get_while_stack_depth(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |_vm, st| {
        Ok(Value::Integer(st.while_stack.len() as i64))
    })
}
fn kag_get_local_variables_depth(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        Ok(Value::Integer(st.local_vars_size(vm)))
    })
}
fn kag_get_local_variables(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    with_state(vm, this, |vm, st| {
        st.ensure_dicts(vm);
        Ok(Value::Object(st.local_variables.unwrap()))
    })
}

native_class! {
    class ExtKagParserImpl: KAGPARSER_EXT_CLASS {
        name: "ExtKAGParser";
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
            (getter "enableNP" => kag_get_enable_np),
            (setter "enableNP" => kag_set_enable_np),
            (getter "fuzzyReturn" => kag_get_fuzzy_return),
            (setter "fuzzyReturn" => kag_set_fuzzy_return),
            (getter "returnErrorStorage" => kag_get_return_error_storage),
            (setter "returnErrorStorage" => kag_set_return_error_storage),
            (getter "macros" => kag_get_macros),
            (getter "macroParams" => kag_get_macro_params),
            (getter "mp" => kag_get_macro_params),
            (getter "callStackDepth" => kag_get_call_stack_depth),
            (getter "curStorage" => kag_get_cur_storage),
            (setter "curStorage" => kag_set_cur_storage),
            (getter "curLabel" => kag_get_cur_label),
            (getter "multiLineTagEnabled" => kag_get_multi_line),
            (setter "multiLineTagEnabled" => kag_set_multi_line),
            (getter "numericMacroArgumentsEnabled" => kag_get_numeric_macro_args),
            (setter "numericMacroArgumentsEnabled" => kag_set_numeric_macro_args),
            (getter "currentLocalVariables" => kag_get_current_local_variables),
            (getter "lf" => kag_get_current_local_variables),
            (getter "prelf" => kag_get_previous_local_variables),
            (getter "pmacros" => kag_get_param_macros),
            (getter "ifLevel" => kag_get_if_level),
            (getter "whileStackDepth" => kag_get_while_stack_depth),
            (getter "localVariablesDepth" => kag_get_local_variables_depth),
            (getter "localVariables" => kag_get_local_variables),
        }
    }
}

fn kag_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Plugin registration (ExtKAGParser.dll replaces the global KAGParser class)
// ---------------------------------------------------------------------------

fn register_extkagparser(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.replace_global_class("KAGParser", &KAGPARSER_EXT_CLASS)
}

pub static EXTKAGPARSER_PLUGIN: PluginDef = PluginDef {
    name: "ExtKAGParser.dll",
    register: register_extkagparser,
    unregister: None,
};
