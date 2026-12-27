//! Rust port of the original `csvParser.dll` plugin (`plugins/csvParser.cpp`).
//!
//! Registers the native `CSVParser` class: CSV/TSV parser with quoted fields,
//! multiline quoted fields, `parseStorage` (storage text / raw UTF-8) and the
//! `doLine(columns, lineNo)` callback target.

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use krkr_core::filesystem::storage::decode_text_file;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};

pub struct CsvParserState {
    target: Option<ObjId>,
    /// Remaining input as Unicode characters (original `IFileStr::dat`).
    text: Option<Vec<char>>,
    pos: usize,
    line_no: i64,
    separator: char,
    newline: String,
}

impl Default for CsvParserState {
    fn default() -> Self {
        CsvParserState {
            target: None,
            text: None,
            pos: 0,
            line_no: 0,
            separator: ',',
            newline: "\r\n".to_string(),
        }
    }
}

impl tjs2::NativeState for CsvParserState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.target {
            out.push(id);
        }
    }
}

/// `IFileStr::addNextLine`: append the next physical line (without its line
/// terminator) to `line`; returns `false` at EOF when nothing was read.
fn add_next_line(text: &[char], pos: &mut usize, line: &mut Vec<char>) -> bool {
    let mut l = 0usize;
    let mut c_is_eof = true;
    loop {
        let Some(&c) = text.get(*pos) else {
            c_is_eof = true;
            break;
        };
        *pos += 1;
        c_is_eof = false;
        let eol = if c == '\r' {
            if let Some(&next) = text.get(*pos) {
                if next == '\n' {
                    *pos += 1;
                }
            }
            true
        } else {
            c == '\n'
        };
        if eol {
            break;
        }
        line.push(c);
        l += 1;
    }
    l > 0 || !c_is_eof
}

fn find_char(line: &[char], ch: char, start: usize) -> usize {
    let mut i = start;
    while i < line.len() {
        if line[i] == ch {
            return i;
        }
        i += 1;
    }
    i
}

/// `NI_CSVParser::split` over the current accumulated `line`.
fn split_fields(
    line: &mut Vec<char>,
    text: &[char],
    pos: &mut usize,
    separator: char,
    newline: &str,
) -> Vec<String> {
    let mut fields = Vec::new();
    if line.is_empty() {
        return fields;
    }
    let mut i = 0usize;
    loop {
        let mut fld = String::new();
        let mut j;
        if i < line.len() && line[i] == '"' {
            i += 1;
            j = i;
            loop {
                let mut closed = false;
                while j < line.len() {
                    if line[j] == '"' {
                        j += 1;
                        if j >= line.len() || line[j] != '"' {
                            // Closing quote: append the remainder up to the
                            // next separator (original goto next path).
                            let mut k = find_char(line, separator, j);
                            if k > line.len() {
                                k = line.len();
                            }
                            let count = k.saturating_sub(j);
                            for _ in 0..count {
                                fld.push(line[j]);
                                j += 1;
                            }
                            closed = true;
                            break;
                        }
                        // Escaped `""`: emit one quote and skip both.
                        fld.push('"');
                        j += 1;
                        continue;
                    }
                    fld.push(line[j]);
                    j += 1;
                }
                if closed {
                    break;
                }
                // Multiline quoted field: append newline then continue with
                // the next physical line appended to `line`.
                fld.push_str(newline);
                if !add_next_line(text, pos, line) {
                    break;
                }
            }
        } else {
            j = find_char(line, separator, i);
            if j > line.len() {
                j = line.len();
            }
            for &c in &line[i..j] {
                fld.push(c);
            }
        }
        fields.push(fld);
        i = j + 1;
        if j >= line.len() {
            break;
        }
    }
    fields
}

/// Read and split the next line, incrementing `line_no` and clearing the
/// input at EOF (`NI_CSVParser::getNextLine`).
fn next_line_fields(st: &mut CsvParserState) -> Option<Vec<String>> {
    let text = st.text.take()?;
    let mut pos = st.pos;
    let mut line = Vec::new();
    if !add_next_line(&text, &mut pos, &mut line) {
        st.text = None;
        st.pos = 0;
        return None;
    }
    st.line_no += 1;
    let fields = split_fields(&mut line, &text, &mut pos, st.separator, &st.newline);
    st.text = Some(text);
    st.pos = pos;
    Some(fields)
}

fn load_text(vm: &mut Vm, name: &str, utf8: bool) -> Result<String, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let hb = h.borrow();
    let storage = &hb.storage;
    if utf8 {
        let bytes = storage
            .read(name)
            .ok_or_else(|| TjsThrow::error(format!("cannot open storage {}", name)))?;
        Ok(decode_text_file(&bytes, Some("UTF-8")))
    } else {
        storage
            .read_text(name)
            .ok_or_else(|| TjsThrow::error(format!("cannot open storage {}", name)))
    }
}

fn set_storage_input(
    vm: &mut Vm,
    this: ObjId,
    name: &str,
    utf8: bool,
) -> Result<(), TjsThrow> {
    let text = load_text(vm, name, utf8)?;
    let mut st = vm.native_state_mut::<CsvParserState>(this)?;
    st.text = Some(text.chars().collect());
    st.pos = 0;
    st.line_no = 0;
    Ok(())
}

fn csv_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn csv_finalize(vm: &mut Vm, this: ObjId) {
    if let Ok(mut st) = vm.native_state_mut::<CsvParserState>(this) {
        st.text = None;
        st.target = None;
        st.pos = 0;
    }
}

fn csv_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<CsvParserState>(this)?;
    st.target = None;
    st.separator = ',';
    st.newline = "\r\n".to_string();
    if let Some(a0) = args.first() {
        st.target = a0.as_object();
    }
    if let Some(a1) = args.get(1) {
        let code = tjs2::ops::to_integer(a1);
        st.separator = char::from_u32(code as u32).unwrap_or('\0');
    }
    if let Some(a2) = args.get(2) {
        st.newline = tjs2::ops::to_string(a2);
    }
    Ok(Value::Void)
}

fn csv_init(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let text = tjs2::ops::to_string(&args[0]);
    let mut st = vm.native_state_mut::<CsvParserState>(this)?;
    st.text = Some(text.chars().collect());
    st.pos = 0;
    st.line_no = 0;
    Ok(Value::Void)
}

fn csv_init_storage(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = tjs2::ops::to_string(&args[0]);
    let utf8 = args
        .get(1)
        .map(tjs2::ops::truthy)
        .unwrap_or(false);
    set_storage_input(vm, this, &name, utf8)?;
    Ok(Value::Void)
}

fn csv_get_next_line(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let fields = {
        let mut st = vm.native_state_mut::<CsvParserState>(this)?;
        next_line_fields(&mut st)
    };
    let Some(fields) = fields else {
        return Ok(Value::Void);
    };
    let items = fields.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

fn csv_current_line_number(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<CsvParserState>(this)?.line_no,
    ))
}

/// `NI_CSVParser::parse`: feed each row to `target.doLine(columns, lineNo)`.
fn parse_current(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let target = {
        let st = vm.native_state::<CsvParserState>(this)?;
        if st.text.is_none() {
            return Ok(());
        }
        st.target.unwrap_or(this)
    };
    if vm.arena.get(target).is_none() || !vm.has_member(target, "doLine")? {
        return Ok(());
    }
    let method = vm.get_property(target, "doLine")?;
    loop {
        let next = {
            let mut st = vm.native_state_mut::<CsvParserState>(this)?;
            next_line_fields(&mut st).map(|fields| (fields, st.line_no))
        };
        let Some((fields, line_no)) = next else {
            break;
        };
        let columns = tjs2::new_array(
            vm,
            fields.into_iter().map(Value::string).collect(),
        );
        vm.call_value(
            method.clone(),
            Some(target),
            vec![columns, Value::Integer(line_no)],
        )?;
    }
    let mut st = vm.native_state_mut::<CsvParserState>(this)?;
    st.text = None;
    st.pos = 0;
    Ok(())
}

fn csv_parse(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(a0) = args.first() {
        // `parse(text, ...)`: first argument is the CSV text itself.
        let text = tjs2::ops::to_string(a0);
        let mut st = vm.native_state_mut::<CsvParserState>(this)?;
        st.text = Some(text.chars().collect());
        st.pos = 0;
        st.line_no = 0;
    }
    parse_current(vm, this)?;
    Ok(Value::Void)
}

fn csv_parse_storage(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(a0) = args.first() {
        let name = tjs2::ops::to_string(a0);
        let utf8 = args
            .get(1)
            .map(tjs2::ops::truthy)
            .unwrap_or(false);
        set_storage_input(vm, this, &name, utf8)?;
    }
    parse_current(vm, this)?;
    Ok(Value::Void)
}

native_class! {
    class CsvParserImpl: CSV_PARSER_CLASS {
        name: "CSVParser";
        state: CsvParserState;
        construct: csv_construct;
        finalize: csv_finalize;
        members: {
            (method "finalize" => csv_noop),
            (method "init" => csv_init),
            (method "initStorage" => csv_init_storage),
            (method "getNextLine" => csv_get_next_line),
            (method "parse" => csv_parse),
            (method "parseStorage" => csv_parse_storage),
            (getter "currentLineNumber" => csv_current_line_number),
        }
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&CSV_PARSER_CLASS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "csvParser.dll",
    register,
    unregister: None,
};
