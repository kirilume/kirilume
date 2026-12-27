//! `json.dll` plugin: `Scripts.evalJSON` / `evalJSONStorage` / `saveJSON` /
//! `toJSONString`, ported from `plugins/json.cpp`.

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    ops, MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, PropSlot, TjsThrow, Value, Vm,
};

const UNICODE_BOM: char = '\u{feff}';
const EOF: Option<char> = None;

struct Reader {
    chars: Vec<char>,
    pos: usize,
    is_error: bool,
}

impl Reader {
    fn new(text: &str) -> Self {
        Reader {
            chars: text.chars().collect(),
            pos: 0,
            is_error: false,
        }
    }

    fn getc(&mut self) -> Option<char> {
        if self.pos < self.chars.len() {
            let c = self.chars[self.pos];
            self.pos += 1;
            Some(c)
        } else {
            None
        }
    }

    fn ungetc(&mut self) {
        if self.pos > 0 {
            self.pos -= 1;
        }
    }

    fn error(&mut self, msg: &str) {
        self.is_error = true;
        eprintln!("{}", msg);
    }

    fn to_eol(&mut self) {
        loop {
            match self.getc() {
                None | Some('\n') | Some('\r') => break,
                Some(_) => {}
            }
        }
    }

    fn next_char(&mut self) -> Option<char> {
        loop {
            let c = self.getc();
            match c {
                Some('#') => self.to_eol(),
                Some('/') => match self.getc() {
                    Some('/') => self.to_eol(),
                    Some('*') => loop {
                        match self.getc() {
                            None => {
                                self.error("コメントが閉じていません");
                                return EOF;
                            }
                            Some('*') => {
                                if self.getc() == Some('/') {
                                    break;
                                }
                                self.ungetc();
                            }
                            Some(_) => {}
                        }
                    },
                    _ => {
                        self.ungetc();
                        return Some('/');
                    }
                },
                Some(c) if c == UNICODE_BOM => {}
                Some(c) if c > ' ' => return Some(c),
                _ => {}
            }
        }
    }

    fn next_n(&mut self, n: usize) -> String {
        let mut s = String::new();
        for _ in 0..n {
            match self.getc() {
                None => break,
                Some(c) => s.push(c),
            }
        }
        s
    }

    fn parse_object(&mut self, vm: &mut Vm, out: &mut Value) {
        let dict = tjs2::new_dictionary(vm);
        let dict_id = dict.as_object().unwrap();
        *out = dict;
        loop {
            let c = self.next_char();
            match c {
                None => {
                    self.error("オブジェクトは '}' で終了する必要があります");
                    return;
                }
                Some('}') => return,
                Some(',') | Some(';') => self.ungetc(),
                Some(_) => {
                    self.ungetc();
                    let mut key = Value::Void;
                    self.parse(vm, &mut key);
                    let c = self.next_char();
                    match c {
                        Some('=') => {
                            if self.getc() != Some('>') {
                                self.ungetc();
                            }
                        }
                        Some(':') => {}
                        _ => {
                            self.error("キーの後には ':' または '=' または '=>' が必要です");
                            return;
                        }
                    }
                    let mut value = Value::Void;
                    self.parse(vm, &mut value);
                    let key_s = ops::to_string(&key);
                    let _ = vm.set_prop_value(&Value::Object(dict_id), &key_s, value);
                }
            }
            match self.next_char() {
                Some(';') | Some(',') => {}
                Some('}') => return,
                _ => {
                    self.error(" ',' または ';' または '}' が必要です");
                    return;
                }
            }
        }
    }

    fn parse_array(&mut self, vm: &mut Vm, out: &mut Value) {
        let mut items: Vec<Value> = Vec::new();
        loop {
            let ch = self.next_char();
            match ch {
                None => {
                    self.error("配列は ']' で終了する必要があります");
                    return;
                }
                Some(']') => break,
                Some(',') | Some(';') => {
                    self.ungetc();
                    items.push(Value::Void);
                }
                Some(_) => {
                    self.ungetc();
                    let mut value = Value::Void;
                    self.parse(vm, &mut value);
                    items.push(value);
                }
            }
            match self.next_char() {
                Some(';') | Some(',') => {}
                Some(']') => break,
                _ => {
                    self.error(" ',' または ';' または ']' が必要です");
                    return;
                }
            }
        }
        *out = tjs2::new_array(vm, items);
    }

    fn parse_quote_string(&mut self, quote: char, out: &mut Value) {
        let mut s = String::new();
        loop {
            let c = self.getc();
            match c {
                None | Some('\0') | Some('\n') | Some('\r') => {
                    self.error("文字列が終端していません");
                    return;
                }
                Some('\\') => {
                    let esc = self.getc();
                    match esc {
                        Some('b') => s.push('\u{8}'),
                        Some('f') => s.push('\u{c}'),
                        Some('t') => s.push('\t'),
                        Some('r') => s.push('\r'),
                        Some('n') => s.push('\n'),
                        Some('u') => {
                            let work = self.next_n(4);
                            let code = u32::from_str_radix(work.trim(), 16).unwrap_or(0);
                            if let Some(ch) = char::from_u32(code) {
                                s.push(ch);
                            }
                        }
                        Some('x') => {
                            let work = self.next_n(2);
                            let code = u32::from_str_radix(work.trim(), 16).unwrap_or(0);
                            if let Some(ch) = char::from_u32(code) {
                                s.push(ch);
                            }
                        }
                        Some(c) => s.push(c),
                        None => s.push('\u{ffff}'),
                    }
                }
                Some(c) if c == quote => {
                    *out = Value::string(s);
                    return;
                }
                Some(c) => s.push(c),
            }
        }
    }

    fn parse_number(&mut self, first: char, out: &mut Value) {
        let mut s = String::new();
        let mut ch = Some(first);
        let mut is_double = false;
        while let Some(c) = ch {
            if !matches!(c, '0'..='9' | '.' | '-' | '+' | 'e' | 'E') {
                self.ungetc();
                break;
            }
            if c == '.' {
                is_double = true;
            }
            s.push(c);
            ch = self.getc();
        }
        if is_double {
            *out = Value::Real(parse_float_prefix(&s));
        } else {
            *out = Value::Integer(parse_int_prefix(&s));
        }
    }

    fn parse(&mut self, vm: &mut Vm, out: &mut Value) {
        let ch = self.next_char();
        match ch {
            Some('"') | Some('\'') => self.parse_quote_string(ch.unwrap(), out),
            Some('{') => self.parse_object(vm, out),
            Some('[') => self.parse_array(vm, out),
            Some(c) if matches!(c, '0'..='9' | '.' | '-' | '+') => self.parse_number(c, out),
            Some(c) if c.is_ascii_lowercase() => {
                let mut s = String::new();
                let mut cur = Some(c);
                while let Some(x) = cur {
                    if !x.is_ascii_lowercase() {
                        self.ungetc();
                        break;
                    }
                    s.push(x);
                    cur = self.getc();
                }
                match s.as_str() {
                    "true" => *out = Value::bool(true),
                    "false" => *out = Value::bool(false),
                    "null" | "void" => *out = Value::Void,
                    _ => {
                        self.error(&format!("不明なキーワードです:{}", s));
                        *out = Value::Void;
                    }
                }
            }
            Some(_) => {
                self.error("不明な文字です:");
                *out = Value::Void;
            }
            None => {
                self.error("不明な文字です:");
                *out = Value::Void;
            }
        }
    }
}

fn parse_int_prefix(s: &str) -> i64 {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let mut val: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        val = val
            .saturating_mul(10)
            .saturating_add((bytes[i] - b'0') as i64);
        i += 1;
    }
    if neg {
        -val
    } else {
        val
    }
}

fn parse_float_prefix(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let save = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let digits_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            i = save;
        }
    }
    s[..i].parse::<f64>().unwrap_or(0.0)
}

struct Writer {
    buf: String,
    indent: usize,
    newline_str: &'static str,
}

impl Writer {
    fn new(newline_type: i64) -> Self {
        Writer {
            buf: String::new(),
            indent: 0,
            newline_str: if newline_type == 1 { "\n" } else { "\r\n" },
        }
    }

    fn write(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    fn write_char(&mut self, c: char) {
        self.buf.push(c);
    }

    fn newline(&mut self) {
        self.buf.push_str(self.newline_str);
        for _ in 0..self.indent {
            self.buf.push(' ');
        }
    }

    fn add_indent(&mut self) {
        self.indent += 1;
        self.newline();
    }

    fn del_indent(&mut self) {
        self.indent = self.indent.saturating_sub(1);
        self.newline();
    }
}

fn quote_string(s: &str, w: &mut Writer) {
    w.write_char('"');
    for ch in s.chars() {
        match ch {
            '"' => w.write("\\\""),
            '\\' => w.write("\\\\"),
            '\u{8}' => w.write("\\b"),
            '\u{c}' => w.write("\\f"),
            '\n' => w.write("\\n"),
            '\r' => w.write("\\r"),
            '\t' => w.write("\\t"),
            c if (c as u32) < 0x20 => {
                w.write(&format!("\\u{:04x}", c as u32));
            }
            c => w.write_char(c),
        }
    }
    w.write_char('"');
}

fn get_dict_string(vm: &mut Vm, id: ObjId, w: &mut Writer) {
    w.write_char('{');
    w.add_indent();
    let host = vm.own_host_id(id);
    let mut entries: Vec<(String, Value)> = vm
        .arena
        .get(host)
        .map(|o| {
            o.props
                .iter()
                .filter(|(k, _)| !vm.is_member_hidden(host, k))
                .filter_map(|(k, slot)| match slot {
                    PropSlot::Data(v) => Some((k.clone(), v.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut first = true;
    for (key, value) in entries {
        if first {
            first = false;
        } else {
            w.write_char(',');
            w.newline();
        }
        quote_string(&key, w);
        w.write_char(':');
        get_variant_string(vm, &value, w);
    }
    w.del_indent();
    w.write_char('}');
}

fn get_array_string(vm: &mut Vm, id: ObjId, w: &mut Writer) {
    w.write_char('[');
    w.add_indent();
    let items = vm.array_items(id).unwrap_or_default();
    for (i, item) in items.iter().enumerate() {
        if i != 0 {
            w.write_char(',');
            w.newline();
        }
        get_variant_string(vm, item, w);
    }
    w.del_indent();
    w.write_char(']');
}

fn get_variant_string(vm: &mut Vm, var: &Value, w: &mut Writer) {
    match var {
        Value::Void | Value::Null => w.write("null"),
        Value::Object(id) => {
            let valid = vm.arena.get(*id).map(|o| !o.invalidated).unwrap_or(false);
            if !valid {
                w.write("null");
            } else if vm.is_instance_of_named(var, "Array") {
                get_array_string(vm, *id, w);
            } else {
                get_dict_string(vm, *id, w);
            }
        }
        Value::String(s) => quote_string(s, w),
        Value::Integer(i) => w.write(&i.to_string()),
        Value::Real(r) => {
            let s = ops::real_to_string(*r);
            let s = s.strip_prefix('+').unwrap_or(&s);
            w.write(s);
        }
        Value::Octet(_) => w.write("null"),
    }
}

fn bad_params() -> TjsThrow {
    TjsThrow::error("Argument count mismatch")
}

fn eval_reader(reader: &mut Reader, vm: &mut Vm) -> Result<Value, TjsThrow> {
    let mut result = Value::Void;
    reader.parse(vm, &mut result);
    if reader.is_error {
        return Err(TjsThrow::error("JSONファイル のパースに失敗しました"));
    }
    Ok(result)
}

fn scripts_eval_json(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(text) = args.first() else {
        return Err(bad_params());
    };
    let s = ops::to_string(text);
    let mut reader = Reader::new(&s);
    eval_reader(&mut reader, vm)
}

fn scripts_eval_json_storage(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let Some(file) = args.first() else {
        return Err(bad_params());
    };
    let filename = ops::to_string(file);
    let utf8 = args.get(1).map(ops::to_integer).unwrap_or(0) != 0;
    let bytes = krkr_core::main::plugin::storage_read_vm(vm, &filename)
        .ok_or_else(|| TjsThrow::error(format!("cannot open : {}", filename)))?;
    let text = if utf8 {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        match host_handle(vm) {
            Some(h) => h.borrow().storage.decode_text_bytes(&bytes),
            None => String::from_utf8_lossy(&bytes).into_owned(),
        }
    };
    let mut reader = Reader::new(&text);
    eval_reader(&mut reader, vm)
}

fn scripts_save_json(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let filename = ops::to_string(&args[0]);
    let utf8 = args.get(2).map(ops::to_integer).unwrap_or(0) != 0;
    let newline_type = args.get(3).map(ops::to_integer).unwrap_or(0);
    let mut w = Writer::new(newline_type);
    get_variant_string(vm, &args[1], &mut w);
    let bytes: Vec<u8> = if utf8 {
        w.buf.as_bytes().to_vec()
    } else {
        let mut out = Vec::with_capacity(w.buf.len() * 2);
        for u in w.buf.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    };
    match krkr_core::main::plugin::storage_write_vm(vm, &filename, &bytes) {
        Ok(()) => Ok(Value::Void),
        Err(_) => Err(TjsThrow::error(format!("cannot write : {}", filename))),
    }
}

fn scripts_to_json_string(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(value) = args.first() else {
        return Err(bad_params());
    };
    let newline_type = args.get(1).map(ops::to_integer).unwrap_or(0);
    let mut w = Writer::new(newline_type);
    get_variant_string(vm, value, &mut w);
    Ok(Value::string(w.buf))
}

const JSON_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "evalJSON",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(scripts_eval_json),
    },
    NativeMemberDef {
        name: "evalJSONStorage",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(scripts_eval_json_storage),
    },
    NativeMemberDef {
        name: "saveJSON",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(scripts_save_json),
    },
    NativeMemberDef {
        name: "toJSONString",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(scripts_to_json_string),
    },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Scripts", JSON_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "json.dll",
    register,
    unregister: None,
};
