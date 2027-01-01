//! Original TJS2 register-machine bytecode support.
//!
//! Mirrors `tjsByteCodeLoader.cpp` (file format) and `tjsInterCodeExec.cpp`
//! (execution) from the reference engine.  Scripts compiled to `TJS2100`
//! bytecode are executed by a register VM that shares the same object arena,
//! native classes and property dispatch as the stack-machine compiler in the
//! rest of this crate.

use std::rc::Rc;

use crate::arena::ObjId;
use crate::error::TjsThrow;
use crate::object::{FunctionCode, FunctionObject, ObjectData, PropSlot, ScriptObject};
use crate::ops;
use crate::value::Value;
use crate::vm::Vm;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LegacyContextType {
    TopLevel = 0,
    Function = 1,
    ExprFunction = 2,
    Property = 3,
    PropertySetter = 4,
    PropertyGetter = 5,
    Class = 6,
    SuperClassGetter = 7,
}

impl LegacyContextType {
    fn from_i32(v: i32) -> Option<Self> {
        Some(match v {
            0 => Self::TopLevel,
            1 => Self::Function,
            2 => Self::ExprFunction,
            3 => Self::Property,
            4 => Self::PropertySetter,
            5 => Self::PropertyGetter,
            6 => Self::Class,
            7 => Self::SuperClassGetter,
            _ => return None,
        })
    }
}

/// One loaded `tTJSInterCodeContext` (function, class, property, ...).
pub struct LegacyContext {
    pub name: String,
    pub source_name: Rc<str>,
    pub context_type: LegacyContextType,
    pub max_variable_count: i32,
    pub variable_reserve_count: i32,
    pub max_frame_count: i32,
    pub arg_count: i32,
    pub unnamed_arg_array_base: i32,
    pub collapse_base: i32,
    /// Register-machine code. Operands are kept in their natural form:
    /// register indices are signed register numbers, data operands index
    /// `data`, and jump offsets are relative code-element deltas.
    pub code: Vec<i32>,
    /// Real instruction word count (code is padded with zero words for
    /// unchecked operand reads in the interpreter).
    pub code_real_len: usize,
    pub data: Vec<Value>,
    pub sc_getter_ptrs: Vec<i32>,
    pub super_getter: Option<ObjId>,
    pub prop_setter: Option<ObjId>,
    pub prop_getter: Option<ObjId>,
    pub parent: Option<ObjId>,
    /// True when the function body can observe the complete incoming argument
    /// list (... forwarding, * rest params or collapse parameters), so
    /// exec_legacy must keep a copy of args alongside the register slots.
    pub uses_full_args: bool,
}

impl LegacyContext {
    pub fn gc_children(&self, out: &mut Vec<ObjId>) {
        for v in &self.data {
            if let Value::Object(id) = v {
                out.push(*id);
            }
        }
        out.extend(self.super_getter);
        out.extend(self.prop_setter);
        out.extend(self.prop_getter);
        out.extend(self.parent);
    }
}

pub fn is_tjs2_bytecode(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && &bytes[0..4] == b"TJS2" && &bytes[4..8] == b"100\0"
}

// ---------------------------------------------------------------------------
// Bytecode file reader (port of tjsByteCodeLoader.cpp)
// ---------------------------------------------------------------------------

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b, pos: 0 }
    }

    fn need(&self, n: usize) -> Result<(), TjsThrow> {
        if self.pos.checked_add(n).map(|e| e <= self.b.len()).unwrap_or(false) {
            Ok(())
        } else {
            Err(TjsThrow::error("bytecode file is truncated"))
        }
    }

    fn u16(&mut self) -> Result<u16, TjsThrow> {
        self.need(2)?;
        let v = u16::from_le_bytes([self.b[self.pos], self.b[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn i16(&mut self) -> Result<i16, TjsThrow> {
        Ok(self.u16()? as i16)
    }

    fn i32(&mut self) -> Result<i32, TjsThrow> {
        self.need(4)?;
        let v = i32::from_le_bytes([
            self.b[self.pos],
            self.b[self.pos + 1],
            self.b[self.pos + 2],
            self.b[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    fn u64(&mut self) -> Result<u64, TjsThrow> {
        self.need(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&self.b[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(arr))
    }

    fn skip(&mut self, n: usize) -> Result<(), TjsThrow> {
        self.need(n)?;
        self.pos += n;
        Ok(())
    }
}

struct RawContext {
    parent: i32,
    name: i32,
    context_type: i32,
    max_variable_count: i32,
    variable_reserve_count: i32,
    max_frame_count: i32,
    arg_count: i32,
    unnamed_arg_array_base: i32,
    collapse_base: i32,
    prop_setter: i32,
    prop_getter: i32,
    super_class_getter: i32,
    code: Vec<i32>,
    data_spec: Vec<(i32, i32)>,
    sc_getter_ptrs: Vec<i32>,
    properties: Vec<(i32, i32)>,
}

struct DataArea {
    bytes: Vec<i8>,
    shorts: Vec<i16>,
    longs: Vec<i32>,
    longlongs: Vec<i64>,
    doubles: Vec<f64>,
    strings: Vec<String>,
    octets: Vec<Rc<[u8]>>,
}

fn read_data_area(r: &mut Reader) -> Result<DataArea, TjsThrow> {
    // bytes
    let count = r.i32()?;
    let mut bytes = Vec::new();
    if count > 0 {
        let n = count as usize;
        r.need(n)?;
        bytes.extend(r.b[r.pos..r.pos + n].iter().map(|&b| b as i8));
        r.pos += n;
        let aligned = (n + 3) & !3;
        r.skip(aligned - n)?;
    } else if count < 0 {
        return Err(TjsThrow::error("bytecode has negative byte-array count"));
    }
    // shorts
    let count = r.i32()?;
    let mut shorts = Vec::new();
    if count > 0 {
        let n = count as usize;
        shorts.reserve(n);
        for _ in 0..n {
            shorts.push(r.i16()?);
        }
        if n & 1 == 1 {
            r.skip(2)?;
        }
    }
    // longs (int32)
    let count = r.i32()?;
    let mut longs = Vec::new();
    if count > 0 {
        let n = count as usize;
        longs.reserve(n);
        for _ in 0..n {
            longs.push(r.i32()?);
        }
    }
    // longlongs (int64)
    let count = r.i32()?;
    let mut longlongs = Vec::new();
    if count > 0 {
        let n = count as usize;
        longlongs.reserve(n);
        for _ in 0..n {
            longlongs.push(r.u64()? as i64);
        }
    }
    // doubles
    let count = r.i32()?;
    let mut doubles = Vec::new();
    if count > 0 {
        let n = count as usize;
        doubles.reserve(n);
        for _ in 0..n {
            doubles.push(f64::from_bits(r.u64()?));
        }
    }
    // strings
    let count = r.i32()?;
    let mut strings = Vec::new();
    if count > 0 {
        let n = count as usize;
        strings.reserve(n);
        for _ in 0..n {
            let len = r.i32()?;
            if len < 0 {
                return Err(TjsThrow::error("bytecode has negative string length"));
            }
            let len = len as usize;
            let mut units = Vec::with_capacity(len);
            for _ in 0..len {
                units.push(r.u16()?);
            }
            if len & 1 == 1 {
                r.skip(2)?;
            }
            let s: String = char::decode_utf16(units.into_iter())
                .map(|c| c.unwrap_or('\u{FFFD}'))
                .collect();
            strings.push(s);
        }
    }
    // octets
    let count = r.i32()?;
    let mut octets = Vec::new();
    if count > 0 {
        let n = count as usize;
        octets.reserve(n);
        for _ in 0..n {
            let len = r.i32()?;
            if len < 0 {
                return Err(TjsThrow::error("bytecode has negative octet length"));
            }
            let len = len as usize;
            r.need(len)?;
            let data: Rc<[u8]> = Rc::from(&r.b[r.pos..r.pos + len]);
            r.pos += len;
            let aligned = (len + 3) & !3;
            r.skip(aligned - len)?;
            octets.push(data);
        }
    }
    Ok(DataArea {
        bytes,
        shorts,
        longs,
        longlongs,
        doubles,
        strings,
        octets,
    })
}

fn read_objects(r: &mut Reader, data: &DataArea) -> Result<(Vec<RawContext>, i32), TjsThrow> {
    let toplevel = r.i32()?;
    let objcount = r.i32()?;
    if objcount < 0 {
        return Err(TjsThrow::error("bytecode has negative object count"));
    }
    let mut descs = Vec::with_capacity(objcount as usize);
    for _ in 0..objcount {
        let tag = r.i32()?;
        if tag != i32::from_le_bytes(*b"TJS2") {
            return Err(TjsThrow::error("bytecode object tag is broken"));
        }
        let _obj_size = r.i32()?;
        let parent = r.i32()?;
        let name = r.i32()?;
        let context_type = r.i32()?;
        let max_variable_count = r.i32()?;
        let variable_reserve_count = r.i32()?;
        let max_frame_count = r.i32()?;
        let arg_count = r.i32()?;
        let unnamed_arg_array_base = r.i32()?;
        let collapse_base = r.i32()?;
        let prop_setter = r.i32()?;
        let prop_getter = r.i32()?;
        let super_class_getter = r.i32()?;

        // source positions (debug info)
        let src_count = r.i32()?;
        if src_count > 0 {
            let n = src_count as usize;
            r.skip(n.checked_mul(8).ok_or_else(|| TjsThrow::error("bytecode overflow"))?)?;
        } else if src_count < 0 {
            return Err(TjsThrow::error("bytecode has negative source position count"));
        }

        // code stream (int16 elements)
        let code_count = r.i32()?;
        if code_count < 0 {
            return Err(TjsThrow::error("bytecode has negative code size"));
        }
        let n = code_count as usize;
        let mut code = Vec::with_capacity(n);
        for _ in 0..n {
            code.push(r.i16()? as i32);
        }
        if n & 1 == 1 {
            r.skip(2)?;
        }

        // data variants
        let data_count = r.i32()?;
        if data_count < 0 {
            return Err(TjsThrow::error("bytecode has negative data count"));
        }
        let mut data_spec = Vec::with_capacity(data_count as usize);
        for _ in 0..data_count {
            let ty = r.i16()? as i32;
            let idx = r.i16()? as i32;
            data_spec.push((ty, idx));
        }

        // super class getter pointers
        let sc_count = r.i32()?;
        let mut sc_getter_ptrs = Vec::new();
        if sc_count > 0 {
            sc_getter_ptrs.reserve(sc_count as usize);
            for _ in 0..sc_count {
                sc_getter_ptrs.push(r.i32()?);
            }
        }

        // properties: pairs (name string index, object context index)
        let prop_count = r.i32()?;
        let mut properties = Vec::new();
        if prop_count > 0 {
            properties.reserve(prop_count as usize);
            for _ in 0..prop_count {
                let pname = r.i32()?;
                let pobj = r.i32()?;
                properties.push((pname, pobj));
            }
        }

        let _ = data;
        descs.push(RawContext {
            parent,
            name,
            context_type,
            max_variable_count,
            variable_reserve_count,
            max_frame_count,
            arg_count,
            unnamed_arg_array_base,
            collapse_base,
            prop_setter,
            prop_getter,
            super_class_getter,
            code,
            data_spec,
            sc_getter_ptrs,
            properties,
        });
    }
    Ok((descs, toplevel))
}

fn string_at(data: &DataArea, idx: i32) -> Result<String, TjsThrow> {
    if idx < 0 || idx as usize >= data.strings.len() {
        return Err(TjsThrow::error("bytecode string index out of range"));
    }
    Ok(data.strings[idx as usize].clone())
}

fn resolve_data_value(
    ty: i32,
    idx: i32,
    data: &DataArea,
    ids: &[ObjId],
) -> Result<Value, TjsThrow> {
    Ok(match ty {
        0 => Value::Void,                 // TYPE_VOID
        1 => Value::Null,                 // TYPE_OBJECT (NULL dispatch)
        2 | 10 => {
            // TYPE_INTER_OBJECT / TYPE_INTER_GENERATOR
            if idx < 0 || idx as usize >= ids.len() {
                return Err(TjsThrow::error("bytecode inter-object index out of range"));
            }
            Value::Object(ids[idx as usize])
        }
        3 => Value::string(string_at(data, idx)?), // TYPE_STRING
        4 => {
            // TYPE_OCTET
            if idx < 0 || idx as usize >= data.octets.len() {
                return Err(TjsThrow::error("bytecode octet index out of range"));
            }
            Value::Octet(data.octets[idx as usize].clone())
        }
        5 => {
            if idx < 0 || idx as usize >= data.doubles.len() {
                return Err(TjsThrow::error("bytecode double index out of range"));
            }
            Value::Real(data.doubles[idx as usize])
        }
        6 => {
            if idx < 0 || idx as usize >= data.bytes.len() {
                return Err(TjsThrow::error("bytecode byte index out of range"));
            }
            Value::Integer(data.bytes[idx as usize] as i64)
        }
        7 => {
            if idx < 0 || idx as usize >= data.shorts.len() {
                return Err(TjsThrow::error("bytecode short index out of range"));
            }
            Value::Integer(data.shorts[idx as usize] as i64)
        }
        8 => {
            if idx < 0 || idx as usize >= data.longs.len() {
                return Err(TjsThrow::error("bytecode long index out of range"));
            }
            Value::Integer(data.longs[idx as usize] as i64)
        }
        9 => {
            if idx < 0 || idx as usize >= data.longlongs.len() {
                return Err(TjsThrow::error("bytecode longlong index out of range"));
            }
            Value::Integer(data.longlongs[idx as usize])
        }
        _ => Value::Void,
    })
}

fn opt_index(v: i32, len: usize, what: &str) -> Result<Option<usize>, TjsThrow> {
    if v < 0 {
        return Ok(None);
    }
    if v as usize >= len {
        return Err(TjsThrow::error(format!("bytecode {} index out of range", what)));
    }
    Ok(Some(v as usize))
}

/// Load a TJS2 bytecode module into `vm`, returning the top-level context
/// Instruction length in int32 code words (mirrors tjsInterCodeExec).
fn legacy_instr_len(code: &[i32], pc: usize) -> usize {
    let op = code[pc];
    match op {
        0 | 14 | 119 | 121 | 126 | 127 => 1,
        1 | 2 | 4 | 7 | 8 | 9 | 10 | 88 | 114 | 115 | 120 | 123 | 125 => 3,
        3 | 5 | 6 | 11 | 12 | 13 | 15 | 16 | 17 | 82 | 83 | 86 | 87 | 89 | 90 | 91
        | 92 | 93 | 94 | 95 | 96 | 97 | 98 | 118 | 122 | 124 => 2,
        18..=81 => {
            let rel = op - 18;
            let group = rel / 4;
            let variant = rel % 4;
            if group <= 1 {
                match variant {
                    0 => 2,
                    1 | 2 => 4,
                    _ => 3,
                }
            } else {
                match variant {
                    0 => 3,
                    1 | 2 => 5,
                    _ => 4,
                }
            }
        }
        84 | 85 | 103 | 104 | 105 | 106 | 107 | 108 | 109 | 110 | 111 | 112 | 113 | 116
        | 117 => 4,
        99 | 102 => {
            let argc = code.get(pc + 3).copied().unwrap_or(0);
            let consumed = if argc >= 0 {
                argc as usize + 1
            } else if argc == -2 {
                let fat = code.get(pc + 4).copied().unwrap_or(0).max(0) as usize;
                fat * 2 + 2
            } else {
                1
            };
            3 + consumed
        }
        100 | 101 => {
            let argc = code.get(pc + 4).copied().unwrap_or(0);
            let consumed = if argc >= 0 {
                argc as usize + 1
            } else if argc == -2 {
                let fat = code.get(pc + 5).copied().unwrap_or(0).max(0) as usize;
                fat * 2 + 2
            } else {
                1
            };
            4 + consumed
        }
        _ => 1,
    }
}

/// Whether executing the code can observe the caller's complete argument list.
fn code_uses_full_args(code: &[i32]) -> bool {
    let mut pc = 0usize;
    while pc < code.len() {
        let op = code[pc];
        let argc_pos = match op {
            99 | 102 => Some(pc + 3),
            100 | 101 => Some(pc + 4),
            _ => None,
        };
        if let Some(ap) = argc_pos {
            match code.get(ap).copied() {
                Some(-1) => return true,
                Some(-2) => {
                    let fat = code.get(ap + 1).copied().unwrap_or(0).max(0) as usize;
                    for i in 0..fat {
                        if code.get(ap + 2 + i * 2).copied() == Some(2) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        pc += legacy_instr_len(code, pc).max(1);
    }
    false
}

/// object (which is callable and executes the script when invoked).
pub fn load_bytecode(vm: &mut Vm, source_name: &str, bytes: &[u8]) -> Result<ObjId, TjsThrow> {
    if !is_tjs2_bytecode(bytes) {
        return Err(TjsThrow::error("not a TJS2 bytecode file"));
    }
    let mut r = Reader::new(bytes);
    let _tag = r.i32()?;
    let _ver = r.i32()?;
    let filesize = r.i32()? as usize;
    if filesize != bytes.len() {
        return Err(TjsThrow::error("bytecode file size is broken"));
    }
    let _data_tag = r.i32()?;
    let data_size = r.i32()?;
    if data_size < 0 {
        return Err(TjsThrow::error("bytecode data area size is broken"));
    }
    let data_end = r.pos.checked_add(data_size as usize)
        .ok_or_else(|| TjsThrow::error("bytecode data size overflow"))?;
    if data_end > bytes.len() {
        return Err(TjsThrow::error("bytecode data area is truncated"));
    }
    let data = read_data_area(&mut r)?;
    if r.pos > bytes.len() {
        return Err(TjsThrow::error("bytecode data area overrun"));
    }
    // Position after the DATA area according to the reference layout:
    // header (12 bytes) + data chunk size field? Reference: offset = 12 + size
    // where 12 is FILE_TAG+VER+filesize? It reads DATA tag at 12, size at 16,
    // then sets offset = 12 + size. For well-formed files our reader position
    // equals 20 + (size - 4) = 16 + size = offset + 4, then reads OBJS tag.
    let after_data = 12usize.saturating_add(data_size as usize);
    if after_data + 8 > bytes.len() {
        return Err(TjsThrow::error("bytecode objects area is truncated"));
    }
    let mut ro = Reader::new(bytes);
    ro.pos = after_data;
    let obj_tag = ro.i32()?;
    if obj_tag != i32::from_le_bytes(*b"OBJS") {
        return Err(TjsThrow::error("bytecode objects tag is broken"));
    }
    let _objsize = ro.i32()?;
    let (descs, toplevel) = read_objects(&mut ro, &data)?;
    if descs.is_empty() {
        return Err(TjsThrow::error("bytecode contains no code contexts"));
    }
    let source_rc: Rc<str> = Rc::from(source_name);

    // Allocate placeholder objects for every context so cross references can
    // be resolved to stable object handles.
    let ids: Vec<ObjId> = descs
        .iter()
        .map(|_| vm.alloc_obj(ScriptObject::plain()))
        .collect();

    // Build contexts and install them into their context objects.
    let mut contexts: Vec<Rc<LegacyContext>> = Vec::with_capacity(descs.len());
    for d in &descs {
        let context_type = LegacyContextType::from_i32(d.context_type)
            .ok_or_else(|| TjsThrow::error("bytecode has unknown context type"))?;
        let name = if d.name >= 0 {
            string_at(&data, d.name)?
        } else {
            String::new()
        };
        let mut values = Vec::with_capacity(d.data_spec.len());
        for &(ty, idx) in &d.data_spec {
            values.push(resolve_data_value(ty, idx, &data, &ids)?);
        }
        let super_getter = opt_index(d.super_class_getter, ids.len(), "superclass getter")?
            .map(|i| ids[i]);
        let prop_setter = opt_index(d.prop_setter, ids.len(), "property setter")?.map(|i| ids[i]);
        let prop_getter = opt_index(d.prop_getter, ids.len(), "property getter")?.map(|i| ids[i]);
        let parent = opt_index(d.parent, ids.len(), "parent")?.map(|i| ids[i]);
        let uses_full_args = d.unnamed_arg_array_base >= 0
            || d.collapse_base >= 0
            || code_uses_full_args(&d.code);
        let mut code = d.code.clone();
        let code_real_len = code.len();
        code.resize(code_real_len + 8, 0);
        contexts.push(Rc::new(LegacyContext {
            name,
            source_name: source_rc.clone(),
            context_type,
            max_variable_count: d.max_variable_count,
            variable_reserve_count: d.variable_reserve_count,
            max_frame_count: d.max_frame_count,
            arg_count: d.arg_count,
            unnamed_arg_array_base: d.unnamed_arg_array_base,
            collapse_base: d.collapse_base,
            code,
            code_real_len,
            data: values,
            sc_getter_ptrs: d.sc_getter_ptrs.clone(),
            super_getter,
            prop_setter,
            prop_getter,
            parent,
            uses_full_args,
        }));
    }
    for (i, ctx) in contexts.iter().enumerate() {
        if let Some(o) = vm.arena.get_mut(ids[i]) {
            o.data = ObjectData::Closure(FunctionObject {
                code: FunctionCode::Legacy(ctx.clone()),
                this_obj: None,
                super_class: None,
                canonical: None,
            });
        }
    }

    // Register child contexts as properties on their parent context object
    // (loader registers them with TJS_MEMBERENSURE | TJS_IGNOREPROP).
    for (o, d) in descs.iter().enumerate() {
        if d.properties.is_empty() {
            continue;
        }
        let Some(parent_idx) = opt_index(d.parent, ids.len(), "parent")? else {
            continue;
        };
        let parent_id = ids[parent_idx];
        for &(pname, pobj) in &d.properties {
            let pname = string_at(&data, pname)?;
            let Some(pobj_idx) = opt_index(pobj, ids.len(), "property object")? else {
                continue;
            };
            if let Some(po) = vm.arena.get_mut(parent_id) {
                po.props.insert(
                    pname,
                    PropSlot::Data(Value::Object(ids[pobj_idx])),
                );
            }
        }
        let _ = o;
    }

    let top_idx = opt_index(toplevel, ids.len(), "top-level")?
        .ok_or_else(|| TjsThrow::error("bytecode has no top-level context"))?;
    Ok(ids[top_idx])
}

impl Vm {
    /// Load and execute a top-level TJS2 bytecode script in the global context.
    pub fn eval_bytecode_with_this(
        &mut self,
        source_name: &str,
        bytes: &[u8],
        this_obj: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let top = load_bytecode(self, source_name, bytes)?;
        let this_id = this_obj.unwrap_or(self.globals);
        self.call_value(Value::Object(top), Some(this_id), Vec::new())
    }
}

// ---------------------------------------------------------------------------
// Original variant conversion / operator semantics
// ---------------------------------------------------------------------------

pub(crate) fn convert_error(v: &Value, to: &str) -> TjsThrow {
    TjsThrow::error(format!(
        "cannot convert {} to {}",
        ops::type_of(v),
        to
    ))
}

pub(crate) fn legacy_truthy(v: &Value) -> bool {
    match v {
        Value::Void => false,
        Value::Null => false,
        Value::Integer(i) => *i != 0,
        Value::Real(r) => *r != 0.0,
        Value::String(s) => match ops::parse_tjs_number(s) {
            Some(n) => ops::to_integer(&n) != 0,
            None => false,
        },
        Value::Octet(_) => true,
        Value::Object(_) => true,
    }
}

fn parse_number_or_zero(s: &str) -> Value {
    ops::parse_tjs_number(s).unwrap_or(Value::Integer(0))
}

fn legacy_as_integer(v: &Value) -> Result<i64, TjsThrow> {
    match v {
        Value::Void => Ok(0),
        Value::Null => Err(convert_error(v, "Integer")),
        Value::Integer(i) => Ok(*i),
        Value::Real(r) => Ok(*r as i64),
        Value::String(s) => Ok(ops::to_integer(&parse_number_or_zero(s))),
        Value::Octet(_) | Value::Object(_) => Err(convert_error(v, "Integer")),
    }
}

fn legacy_as_real(v: &Value) -> Result<f64, TjsThrow> {
    match v {
        Value::Void => Ok(0.0),
        Value::Null => Err(convert_error(v, "Real")),
        Value::Integer(i) => Ok(*i as f64),
        Value::Real(r) => Ok(*r),
        Value::String(s) => Ok(ops::to_real(&parse_number_or_zero(s))),
        Value::Octet(_) | Value::Object(_) => Err(convert_error(v, "Real")),
    }
}

fn legacy_to_number(v: &Value) -> Result<Value, TjsThrow> {
    match v {
        Value::Void => Ok(Value::Integer(0)),
        Value::Null => Err(convert_error(v, "Integer/Real")),
        Value::Integer(_) | Value::Real(_) => Ok(v.clone()),
        Value::String(s) => Ok(parse_number_or_zero(s)),
        Value::Octet(_) | Value::Object(_) => Err(convert_error(v, "Integer/Real")),
    }
}

pub(crate) fn legacy_as_string(v: &Value) -> Result<String, TjsThrow> {
    match v {
        Value::Void => Ok(String::new()),
        Value::Octet(_) => Err(convert_error(v, "String")),
        other => Ok(ops::to_string(other)),
    }
}

/// `tTJSVariant::AsString()` returning null for void (original null string
/// variant semantics).
fn legacy_as_string_opt(v: &Value) -> Result<Option<String>, TjsThrow> {
    match v {
        Value::Void => Ok(None),
        Value::Octet(_) => Err(convert_error(v, "String")),
        other => Ok(Some(ops::to_string(other))),
    }
}

fn legacy_as_number(v: &Value) -> Result<Value, TjsThrow> {
    match v {
        Value::Void => Ok(Value::Integer(0)),
        Value::Integer(_) | Value::Real(_) => Ok(v.clone()),
        Value::String(s) => Ok(parse_number_or_zero(s)),
        Value::Null | Value::Octet(_) | Value::Object(_) => {
            Err(convert_error(v, "Integer/Real"))
        }
    }
}

fn legacy_add(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        let mut s = String::with_capacity(x.len() + y.len());
        s.push_str(x);
        s.push_str(y);
        return Ok(Value::string(s));
    }
    if matches!(a, Value::String(_)) || matches!(b, Value::String(_)) {
        let x = legacy_as_string(a)?;
        let y = legacy_as_string(b)?;
        let mut s = String::with_capacity(x.len() + y.len());
        s.push_str(&x);
        s.push_str(&y);
        return Ok(Value::string(s));
    }
    if let (Value::Octet(x), Value::Octet(y)) = (a, b) {
        let mut out = Vec::with_capacity(x.len() + y.len());
        out.extend_from_slice(x);
        out.extend_from_slice(y);
        return Ok(Value::Octet(out.into()));
    }
    if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
        return Ok(Value::Integer(x.wrapping_add(*y)));
    }
    if matches!(a, Value::Void) {
        if matches!(b, Value::Integer(_) | Value::Real(_)) {
            return Ok(b.clone());
        }
    }
    if matches!(b, Value::Void) {
        if matches!(a, Value::Integer(_) | Value::Real(_)) {
            return Ok(a.clone());
        }
    }
    Ok(Value::Real(legacy_as_real(a)? + legacy_as_real(b)?))
}

fn legacy_sub(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
        return Ok(Value::Integer(x.wrapping_sub(*y)));
    }
    let x = legacy_as_number(a)?;
    let y = legacy_as_number(b)?;
    if let (Value::Integer(i), Value::Integer(j)) = (&x, &y) {
        return Ok(Value::Integer(i.wrapping_sub(*j)));
    }
    Ok(Value::Real(legacy_as_real(&x)? - legacy_as_real(&y)?))
}

fn legacy_mul(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
        return Ok(Value::Integer(x.wrapping_mul(*y)));
    }
    let x = legacy_as_number(a)?;
    let y = legacy_as_number(b)?;
    if let (Value::Integer(i), Value::Integer(j)) = (&x, &y) {
        return Ok(Value::Integer(i.wrapping_mul(*j)));
    }
    Ok(Value::Real(legacy_as_real(&x)? * legacy_as_real(&y)?))
}

fn legacy_div(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    Ok(Value::Real(legacy_as_real(a)? / legacy_as_real(b)?))
}

fn legacy_idiv(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    let x = legacy_as_integer(a)?;
    let y = legacy_as_integer(b)?;
    if y == 0 {
        return Err(TjsThrow::error("division by zero"));
    }
    Ok(Value::Integer(x.wrapping_div(y)))
}

fn legacy_mod(a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    let x = legacy_as_integer(a)?;
    let y = legacy_as_integer(b)?;
    if y == 0 {
        return Err(TjsThrow::error("division by zero"));
    }
    Ok(Value::Integer(x.wrapping_rem(y)))
}

fn legacy_cmp_lt(a: &Value, b: &Value) -> Result<bool, TjsThrow> {
    match (a, b) {
        (Value::String(x), Value::String(y)) => Ok(x.as_ref() < y.as_ref()),
        (Value::Integer(x), Value::Integer(y)) => Ok(x < y),
        _ => {
            let x = legacy_as_real(a)?;
            let y = legacy_as_real(b)?;
            Ok(x < y)
        }
    }
}

fn legacy_cmp_gt(a: &Value, b: &Value) -> Result<bool, TjsThrow> {
    match (a, b) {
        (Value::String(x), Value::String(y)) => Ok(x.as_ref() > y.as_ref()),
        (Value::Integer(x), Value::Integer(y)) => Ok(x > y),
        _ => {
            let x = legacy_as_real(a)?;
            let y = legacy_as_real(b)?;
            Ok(x > y)
        }
    }
}

fn legacy_increment(v: &Value, delta: i64) -> Result<Value, TjsThrow> {
    let v = match v {
        Value::String(s) => parse_number_or_zero(s),
        other => other.clone(),
    };
    match v {
        Value::Void => Ok(Value::Integer(delta)),
        Value::Integer(i) => Ok(Value::Integer(i.wrapping_add(delta))),
        Value::Real(r) => Ok(Value::Real(r + delta as f64)),
        other => Err(convert_error(&other, "Integer/Real")),
    }
}

fn legacy_changesign(v: &Value) -> Result<Value, TjsThrow> {
    if let Value::Integer(i) = v {
        return Ok(Value::Integer(i.wrapping_neg()));
    }
    match legacy_as_number(v)? {
        Value::Integer(i) => Ok(Value::Integer(i.wrapping_neg())),
        Value::Real(r) => Ok(Value::Real(-r)),
        other => Ok(other),
    }
}

fn apply_op_group(op_group: u8, cur: &Value, rhs: Option<&Value>) -> Result<Value, TjsThrow> {
    if op_group == 0 {
        return legacy_increment(cur, 1);
    }
    if op_group == 1 {
        return legacy_increment(cur, -1);
    }
    let rhs = rhs.ok_or_else(|| TjsThrow::error("missing operand"))?;
    match op_group {
        2 => Ok(Value::bool(legacy_truthy(cur) || legacy_truthy(rhs))), // LOR ||=
        3 => Ok(Value::bool(legacy_truthy(cur) && legacy_truthy(rhs))), // LAND &&=
        4 => Ok(Value::Integer(legacy_as_integer(cur)? | legacy_as_integer(rhs)?)),
        5 => Ok(Value::Integer(legacy_as_integer(cur)? ^ legacy_as_integer(rhs)?)),
        6 => Ok(Value::Integer(legacy_as_integer(cur)? & legacy_as_integer(rhs)?)),
        7 => {
            let l = legacy_as_integer(cur)?;
            let r = legacy_as_integer(rhs)?;
            Ok(Value::Integer(l.wrapping_shr((r & 63) as u32)))
        }
        8 => {
            let l = legacy_as_integer(cur)?;
            let r = legacy_as_integer(rhs)?;
            Ok(Value::Integer(l.wrapping_shl((r & 63) as u32)))
        }
        9 => {
            let l = legacy_as_integer(cur)?;
            let r = legacy_as_integer(rhs)?;
            Ok(Value::Integer(((l as u64) >> ((r & 63) as u32)) as i64))
        }
        10 => legacy_add(cur, rhs),
        11 => legacy_sub(cur, rhs),
        12 => legacy_mod(cur, rhs),
        13 => legacy_div(cur, rhs),
        14 => legacy_idiv(cur, rhs),
        15 => legacy_mul(cur, rhs),
        _ => Err(TjsThrow::error("internal error: bad operator group")),
    }
}

// ---------------------------------------------------------------------------
// Legacy property access / call helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegacySetResult {
    Set,
    Missing,
}

pub(crate) fn legacy_ctx_rc(vm: &Vm, id: ObjId) -> Option<Rc<LegacyContext>> {
    match vm.arena.get(id).map(|o| &o.data) {
        Some(ObjectData::Closure(fo)) => match &fo.code {
            FunctionCode::Legacy(ctx) => Some(ctx.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn legacy_fo(vm: &Vm, id: ObjId) -> Option<FunctionObject> {
    match vm.arena.get(id).map(|o| &o.data) {
        Some(ObjectData::Closure(fo)) => match &fo.code {
            FunctionCode::Legacy(_) => Some(fo.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn canonical_of(vm: &Vm, id: ObjId) -> Option<ObjId> {
    legacy_fo(vm, id).and_then(|fo| fo.canonical)
}

/// The `ObjThis` carried by a bound closure / class / property object value.
pub(crate) fn closure_bound_this(vm: &Vm, v: &Value) -> Option<ObjId> {
    let Value::Object(id) = v else { return None };
    match vm.arena.get(*id).map(|o| &o.data) {
        Some(ObjectData::Closure(fo)) => fo.this_obj,
        Some(ObjectData::Class(cd)) => cd.this_obj,
        Some(ObjectData::Native(_)) => vm.property_object_this(*id),
        Some(ObjectData::SelfBound(t)) => Some(*t),
        _ => None,
    }
}

pub(crate) fn legacy_property_getter_info(
    vm: &Vm,
    v: &Value,
) -> Option<(Rc<LegacyContext>, Option<ObjId>)> {
    let Value::Object(id) = v else { return None };
    let fo = legacy_fo(vm, *id)?;
    let ctx = match &fo.code {
        FunctionCode::Legacy(c) => c.clone(),
        _ => return None,
    };
    if ctx.context_type != LegacyContextType::Property {
        return None;
    }
    Some((ctx, fo.this_obj))
}

pub(crate) fn call_legacy_property_get(
    vm: &mut Vm,
    ctx: &Rc<LegacyContext>,
    selected_this: ObjId,
) -> Result<Value, TjsThrow> {
    let Some(gid) = ctx.prop_getter else {
        return Err(TjsThrow::error("access denied"));
    };
    let getter_ctx = legacy_ctx_rc(vm, gid)
        .ok_or_else(|| TjsThrow::error("internal error: missing property getter"))?;
    exec_legacy(vm, getter_ctx, Some(selected_this), Vec::new(), 0, Some(gid))
}

pub(crate) fn call_legacy_property_set(
    vm: &mut Vm,
    ctx: &Rc<LegacyContext>,
    selected_this: ObjId,
    val: Value,
) -> Result<(), TjsThrow> {
    let Some(sid) = ctx.prop_setter else {
        return Err(TjsThrow::error("cannot assign to a read-only property"));
    };
    let setter_ctx = legacy_ctx_rc(vm, sid)
        .ok_or_else(|| TjsThrow::error("internal error: missing property setter"))?;
    exec_legacy(vm, setter_ctx, Some(selected_this), vec![val], 0, Some(sid))?;
    Ok(())
}

fn member_not_found(name: &str) -> TjsThrow {
    TjsThrow::error(format!("Member \"{}\" does not exist", name))
}

fn null_access() -> TjsThrow {
    TjsThrow::error("null access")
}

fn effective_this_for_prop(vm: &Vm, receiver: &Value, caller_this: ObjId) -> ObjId {
    closure_bound_this(vm, receiver).unwrap_or(caller_this)
}

fn get_prop_from_object(
    vm: &mut Vm,
    id: ObjId,
    name: &str,
    ignoreprop: bool,
    selected_this: ObjId,
    caller_this: ObjId,
    must_exist: bool,
) -> Result<Option<Value>, TjsThrow> {
    vm.ensure_valid(id)?;
    // Fast path: own scalar data member (the overwhelmingly common case for
    // plain objects / dictionaries / instances). Scalar data never needs
    // property-object or this-binding handling, so skip member resolution.
    let own_slot = match vm.arena.get(id).and_then(|o| o.props.get(name)) {
        Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_)) => {
            return Ok(Some(v.clone()));
        }
        Some(_) => true,
        None => false,
    };
    if let Some(hit) = if own_slot {
        vm.resolve_member(id, name)?
    } else {
        vm.resolve_member_no_own(id, name)?
    } {
        if ignoreprop {
            match &hit.slot {
                PropSlot::Data(v) => return Ok(Some(v.clone())),
                PropSlot::Accessor { get, set, .. } => {
                    let raw_id = vm.self_bound_target(id).unwrap_or(id);
                    let v = vm.accessor_raw_value(raw_id, *get, *set);
                    return Ok(Some(v));
                }
                _ => {
                    let v = vm.member_get(id, hit)?;
                    return Ok(Some(v));
                }
            }
        }
        let v = vm.member_get(id, hit)?;
        return Ok(Some(v));
    }
    let _ = selected_this;
    let _ = caller_this;
    if let Some(h) = vm.find_class_ops(id, |o| o.get_member) {
        if let Some(v) = h(vm, id, name)? {
            return Ok(Some(v));
        }
    }
    if let Some(v) = vm.missing_get(id, name)? {
        return Ok(Some(v));
    }
    if !must_exist && vm.is_dictionary_object(id) {
        return Ok(Some(Value::Void));
    }
    Ok(None)
}

fn get_own_prop_opt(
    vm: &mut Vm,
    id: ObjId,
    name: &str,
    ignoreprop: bool,
) -> Result<Option<Value>, TjsThrow> {
    vm.ensure_valid(id)?;
    let Some(hit) = vm.resolve_own_member(id, name) else {
        return Ok(None);
    };
    if ignoreprop {
        match &hit.slot {
            PropSlot::Data(v) => return Ok(Some(v.clone())),
            PropSlot::Accessor { get, set, .. } => {
                let v = vm.accessor_raw_value(id, *get, *set);
                return Ok(Some(v));
            }
            _ => {}
        }
    }
    let v = vm.member_get(id, hit)?;
    Ok(Some(v))
}

fn get_prop_opt(
    vm: &mut Vm,
    receiver: &Value,
    name: &str,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<Option<Value>, TjsThrow> {
    get_prop_opt_ex(vm, receiver, name, ignoreprop, caller_this, false)
}

fn get_prop_opt_ex(
    vm: &mut Vm,
    receiver: &Value,
    name: &str,
    ignoreprop: bool,
    caller_this: ObjId,
    must_exist: bool,
) -> Result<Option<Value>, TjsThrow> {

    // Fast path: own scalar data member on an ordinary valid object. Scalar
    // data never needs this-binding or property-object handling, so skip the
    // receiver classification and a second arena lookup.
    if let Value::Object(id) = receiver {
        let id = *id;
        if !vm.is_legacy_proxy(id) {
            if let Some(o) = vm.arena.get(id) {
                if !o.invalidated {
                    return get_prop_from_object(
                        vm,
                        id,
                        name,
                        ignoreprop,
                        id,
                        caller_this,
                        must_exist,
                    );
                }
            }
        }
    }
    let selected_this = effective_this_for_prop(vm, receiver, caller_this);
    match receiver {
        Value::String(s) => {
            if name == "length" {
                return Ok(Some(Value::Integer(s.chars().count() as i64)));
            }
            if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                let n = crate::vm::octet_atoi(name);
                let len = s.chars().count() as i64;
                if n == len {
                    return Ok(Some(Value::string("")));
                }
                if n < 0 || n > len {
                    return Err(TjsThrow::error("range error"));
                }
                return Ok(Some(Value::string(
                    s.chars().nth(n as usize).map(|c| c.to_string()).unwrap_or_default(),
                )));
            }
            Err(member_not_found(name))
        }
        Value::Octet(b) => {
            if name == "length" {
                return Ok(Some(Value::Integer(b.len() as i64)));
            }
            if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                let n = crate::vm::octet_atoi(name);
                if n < 0 || n as usize >= b.len() {
                    return Err(TjsThrow::error("range error"));
                }
                return Ok(Some(Value::Integer(b[n as usize] as i64)));
            }
            Err(member_not_found(name))
        }
        Value::Null => Err(null_access()),
        Value::Object(id) => {
            let id = *id;
            if vm.is_legacy_proxy(id) {
                let this_val = if vm.legacy_in_class_init(caller_this) {
                    match get_own_prop_opt(vm, caller_this, name, ignoreprop)? {
                        Some(v) => Some(v),
                        None => vm.missing_get(caller_this, name)?,
                    }
                } else {
                    get_prop_opt_ex(
                        vm,
                        &Value::Object(caller_this),
                        name,
                        ignoreprop,
                        caller_this,
                        must_exist,
                    )?
                };
                if let Some(v) = this_val {
                    return Ok(Some(v));
                }
                let g = vm.globals;
                if caller_this != g {
                    if let Some(v) = get_prop_opt_ex(vm, &Value::Object(g), name, ignoreprop, caller_this, must_exist)? {
                        return Ok(Some(v));
                    }
                }
                return Ok(None);
            }
            match get_prop_from_object(
                vm,
                id,
                name,
                ignoreprop,
                selected_this,
                caller_this,
                must_exist,
            ) {
                Ok(v) => Ok(v),
                // A legacy property getter evaluated via `eval` (e.g. KAGEX's
                // `property canContinue { getter { return hasSuspendSaveData(); } }`)
                // runs with the injected object as `this`, so bare identifier
                // calls must still fall back to globals like the this-proxy
                // path above.
                other => {
                    if caller_this != vm.globals {
                        let g = vm.globals;
                        if let Ok(Some(v)) = get_prop_from_object(vm, g, name, ignoreprop, g, g, false) {
                            return Ok(Some(v));
                        }
                    }
                    if caller_this != id {
                        if let Ok(Some(v)) = get_prop_from_object(vm, caller_this, name, ignoreprop, caller_this, id, false) {
                            return Ok(Some(v));
                        }
                    }
                    other
                }
            }
        }
        Value::Void | Value::Integer(_) | Value::Real(_) => {
            Err(convert_error(receiver, "Object"))
        }
    }
}

fn get_prop_required(
    vm: &mut Vm,
    receiver: &Value,
    name: &str,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<Value, TjsThrow> {
    match get_prop_opt(vm, receiver, name, ignoreprop, caller_this)? {
        Some(v) => Ok(v),
        None => Err(member_not_found(name)),
    }
}

fn set_prop_core(
    vm: &mut Vm,
    target: &Value,
    name: &str,
    val: Value,
    ensure: bool,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<LegacySetResult, TjsThrow> {
    let val = vm.self_bind_value(val, caller_this);
    // `Layer.font` returns a self-bound wrapper with its own identity; writes
    // (including SPIS property-object installation from `objectHookInjection`)
    // must land on the underlying Font object, not on the temporary wrapper.
    let target_owned;
    let mut target_was_self_bound = false;
    let target = match target {
        Value::Object(id) => match vm.self_bound_target(*id) {
            Some(t) => {
                target_was_self_bound = true;
                target_owned = Value::Object(t);
                &target_owned
            }
            None => target,
        },
        _ => target,
    };

    // Fast path: overwrite an existing own scalar data member in place on an
    // ordinary valid object. Mirrors the generic fast path below without the
    // receiver classification, canonical resolution and repeated arena gets.
    if !ignoreprop {
        if let Value::Object(id) = target {
            let id = *id;
            if !vm.is_legacy_proxy(id)
                && !vm.is_prop_sticky(id, name)
                && (vm.call_missing.is_empty() || !vm.call_missing.contains(&id))
            {
                if let Some(o) = vm.arena.get_mut(id) {
                    if !o.invalidated {
                        if let Some(slot) = o.props.get_mut(name) {
                            match slot {
                                PropSlot::Data(v) if !matches!(v, Value::Object(_)) => {
                                    *v = val;
                                    return Ok(LegacySetResult::Set);
                                }
                                PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                                    *slot = PropSlot::Data(val);
                                    return Ok(LegacySetResult::Set);
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
    let selected_this = effective_this_for_prop(vm, target, caller_this);
    match target {
        Value::String(s) => {
            if name == "length"
                || name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false)
            {
                return Err(TjsThrow::error("cannot assign to a property of a string"));
            }
            let _ = s;
            Err(member_not_found(name))
        }
        Value::Octet(b) => {
            if name == "length"
                || name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false)
            {
                return Err(TjsThrow::error("cannot assign to a property of an octet"));
            }
            let _ = b;
            Err(member_not_found(name))
        }
        Value::Null => Err(null_access()),
        Value::Object(id) => {
            let id = *id;
            if vm.is_prop_sticky(id, name) {
                return Ok(LegacySetResult::Set);
            }
            if vm.is_legacy_proxy(id) {
                let r = set_prop_core(
                    vm,
                    &Value::Object(caller_this),
                    name,
                    val.clone(),
                    ensure,
                    ignoreprop,
                    caller_this,
                )?;
                if r == LegacySetResult::Set {
                    return Ok(r);
                }
                let g = vm.globals;
                if caller_this != g {
                    return set_prop_core(
                        vm,
                        &Value::Object(g),
                        name,
                        val,
                        ensure,
                        ignoreprop,
                        caller_this,
                    );
                }
                return Ok(LegacySetResult::Missing);
            }
            vm.ensure_valid(id)?;
            let host = canonical_of(vm, id).unwrap_or(id);
            let is_class_like = vm.is_class_object(id);

            // Reference tTJSCustomObject::PropSet checks CallMissing before
            // MEMBERENSURE / IGNOREPROP handling whenever no member exists.
            if vm.call_missing.contains(&id) && vm.resolve_member(id, name)?.is_none() {
                if vm.missing_set(id, name, val.clone())? {
                    return Ok(LegacySetResult::Set);
                }
            }

            if ignoreprop {
                // Installing a property object onto another object (reference
                // `objectHookInjection`: `target[prop] = &srcProp` with SPIS).
                // For a self-bound receiver (`Layer.font`), store it unbound
                // (reference property context ObjThis=NULL), so later accesses
                // through the self-bound reference supply the Font as this.
                let val = match &val {
                    Value::Object(pid) if target_was_self_bound && vm.is_property_object(*pid) => {
                        vm.bind_property_this(*pid, None)
                    }
                    _ => val,
                };
                if let Some(o) = vm.arena.get_mut(host) {
                    if let Some(slot) = o.props.get_mut(name) {
                        *slot = PropSlot::Data(val);
                        return Ok(LegacySetResult::Set);
                    }
                    if ensure {
                        o.props.insert(name.to_string(), PropSlot::Data(val));
                        return Ok(LegacySetResult::Set);
                    }
                }
                return Ok(if ensure {
                    LegacySetResult::Set
                } else {
                    LegacySetResult::Missing
                });
            }

            // Fast path: replace an existing plain own data slot in place.
            let mut own_setter: Option<Option<crate::object::AccessorSetter>> = None;
            if let Some(slot) = vm.arena.get_mut(host).and_then(|o| o.props.get_mut(name)) {
                match slot {
                    PropSlot::Data(v) if !matches!(v, Value::Object(_)) => {
                        *v = val;
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                        *slot = PropSlot::Data(val);
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::Accessor { set, .. } => {
                        own_setter = Some(*set);
                    }
                    _ => {}
                }
            }
            if let Some(set) = own_setter {
                let this = if is_class_like { selected_this } else { id };
                vm.call_setter(this, set, val, name)?;
                return Ok(LegacySetResult::Set);
            }

            // Own property (on canonical context object for bound wrappers).
            if let Some(slot) = vm.arena.get(host).and_then(|o| o.props.get(name).cloned()) {
                match slot {
                    PropSlot::Data(existing) => {
                        if let Some((pctx, pthis)) = legacy_property_getter_info(vm, &existing) {
                            let sel = pthis.unwrap_or(selected_this);
                            call_legacy_property_set(vm, &pctx, sel, val)?;
                            return Ok(LegacySetResult::Set);
                        }
                        if let Value::Object(pid) = &existing {
                            if vm.is_property_object(*pid) {
                                let default_this = if is_class_like { selected_this } else { id };
                                let sel = vm.property_object_this(*pid).unwrap_or(default_this);
                                vm.property_object_set(*pid, sel, val)?;
                                return Ok(LegacySetResult::Set);
                            }
                        }
                        if let Some(o) = vm.arena.get_mut(host) {
                            if let Some(slot) = o.props.get_mut(name) {
                                *slot = PropSlot::Data(val);
                            }
                        }
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::Accessor { set, .. } => {
                        let this = if is_class_like { selected_this } else { id };
                        vm.call_setter(this, set, val, name)?;
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                        if let Some(o) = vm.arena.get_mut(host) {
                            o.props.insert(name.to_string(), PropSlot::Data(val));
                        }
                        return Ok(LegacySetResult::Set);
                    }
                }
            }

            // Inherited (class/native meta) or missing.
            if let Some(hit) = vm.resolve_member(id, name)? {
                match hit.slot {
                    PropSlot::Accessor { set, .. } => {
                        let this = if is_class_like {
                            selected_this
                        } else {
                            vm.effective_class_this(id)
                        };
                        vm.call_setter(this, set, val, name)?;
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::Data(existing) => {
                        if let Some((pctx, pthis)) = legacy_property_getter_info(vm, &existing) {
                            let sel = pthis.unwrap_or(selected_this);
                            call_legacy_property_set(vm, &pctx, sel, val)?;
                            return Ok(LegacySetResult::Set);
                        }
                        if let Value::Object(pid) = &existing {
                            if vm.is_property_object(*pid) {
                                let default_this = if is_class_like { selected_this } else { id };
                                let sel = vm.property_object_this(*pid).unwrap_or(default_this);
                                vm.property_object_set(*pid, sel, val)?;
                                return Ok(LegacySetResult::Set);
                            }
                        }
                        if let Some(o) = vm.arena.get_mut(id) {
                            o.props.insert(name.to_string(), PropSlot::Data(val));
                        }
                        return Ok(LegacySetResult::Set);
                    }
                    PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                        if let Some(o) = vm.arena.get_mut(id) {
                            o.props.insert(name.to_string(), PropSlot::Data(val));
                        }
                        return Ok(LegacySetResult::Set);
                    }
                }
            }
            if vm.missing_set(id, name, val.clone())? {
                return Ok(LegacySetResult::Set);
            }
            if ensure {
                if let Some(o) = vm.arena.get_mut(host) {
                    o.props.insert(name.to_string(), PropSlot::Data(val));
                }
                return Ok(LegacySetResult::Set);
            }
            Ok(LegacySetResult::Missing)
        }
        Value::Void | Value::Integer(_) | Value::Real(_) => Err(convert_error(target, "Object")),
    }
}

fn set_prop_required(
    vm: &mut Vm,
    target: &Value,
    name: &str,
    val: Value,
    ensure: bool,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<(), TjsThrow> {
    match set_prop_core(vm, target, name, val, ensure, ignoreprop, caller_this)? {
        LegacySetResult::Set => Ok(()),
        LegacySetResult::Missing => Err(member_not_found(name)),
    }
}

fn get_index_opt(
    vm: &mut Vm,
    receiver: &Value,
    idx: &Value,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<Option<Value>, TjsThrow> {
    get_index_opt_ex(vm, receiver, idx, ignoreprop, caller_this, false)
}

fn get_index_opt_ex(
    vm: &mut Vm,
    receiver: &Value,
    idx: &Value,
    ignoreprop: bool,
    caller_this: ObjId,
    must_exist: bool,
) -> Result<Option<Value>, TjsThrow> {
    match receiver {
        Value::String(_) | Value::Octet(_) => {
            let name = match idx {
                Value::Integer(i) => i.to_string(),
                Value::Real(r) => ops::real_to_string(*r),
                other => ops::to_string(other),
            };
            get_prop_opt_ex(vm, receiver, &name, ignoreprop, caller_this, must_exist)
        }
        Value::Null => Err(null_access()),
        Value::Object(id) => {
            let id = *id;
            // Fast path: integer index into a valid array, single arena access.
            if let (Value::Integer(n), false) = (idx, vm.is_legacy_proxy(id)) {
                if let Some(o) = vm.arena.get(id) {
                    if !o.invalidated {
                        if let ObjectData::Native(store) = &o.data {
                            if let Some(s) = store.find::<crate::array::ArrayState>() {
                                let len = s.items.len();
                                let i = if *n < 0 { len as i64 + *n } else { *n };
                                if i < 0 || i as usize >= len {
                                    return Ok(Some(Value::Void));
                                }
                                return Ok(Some(s.items[i as usize].clone()));
                            }
                        }
                    }
                }
            }
            if vm.is_legacy_proxy(id) {
                if let Some(v) =
                    get_index_opt_ex(vm, &Value::Object(caller_this), idx, ignoreprop, caller_this, must_exist)?
                {
                    return Ok(Some(v));
                }
                let g = vm.globals;
                if caller_this != g {
                    return get_index_opt_ex(
                        vm,
                        &Value::Object(g),
                        idx,
                        ignoreprop,
                        caller_this,
                        must_exist,
                    );
                }
                return Ok(None);
            }
            vm.ensure_valid(id)?;
            let is_array = vm
                .arena
                .get(id)
                .map(|o| {
                    matches!(
                        &o.data,
                        ObjectData::Native(store)
                            if store.find::<crate::array::ArrayState>().is_some()
                    )
                })
                .unwrap_or(false);
            if is_array {
                return Ok(Some(crate::array::array_get_index(vm, id, idx)?));
            }
            if let Some(f) = vm.find_class_ops(id, |o| o.get_index) {
                return Ok(Some(f(vm, id, idx)?));
            }
            let key = match idx {
                Value::Integer(i) => i.to_string(),
                Value::String(s) => s.to_string(),
                Value::Void => {
                    // PropGet with membername NULL (default member probe).
                    return Ok(None);
                }
                other => legacy_as_string(other)?,
            };
            let selected_this = effective_this_for_prop(vm, receiver, caller_this);
            get_prop_from_object(vm, id, &key, ignoreprop, selected_this, caller_this, must_exist)
        }
        Value::Void | Value::Integer(_) | Value::Real(_) => {
            Err(convert_error(receiver, "Object"))
        }
    }
}

fn get_index_required(
    vm: &mut Vm,
    receiver: &Value,
    idx: &Value,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<Value, TjsThrow> {
    match get_index_opt(vm, receiver, idx, ignoreprop, caller_this)? {
        Some(v) => Ok(v),
        None => Err(member_not_found(&ops::to_string(idx))),
    }
}

fn set_index_core(
    vm: &mut Vm,
    target: &Value,
    idx: &Value,
    val: Value,
    ensure: bool,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<LegacySetResult, TjsThrow> {
    let val = vm.self_bind_value(val, caller_this);
    match target {
        Value::String(_) => {
            let name = ops::to_string(idx);
            if name == "length"
                || name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false)
            {
                Err(TjsThrow::error("cannot assign to a property of a string"))
            } else {
                Err(member_not_found(&name))
            }
        }
        Value::Octet(_) => {
            let name = ops::to_string(idx);
            if name == "length"
                || name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false)
            {
                Err(TjsThrow::error("cannot assign to a property of an octet"))
            } else {
                Err(member_not_found(&name))
            }
        }
        Value::Null => Err(null_access()),
        Value::Object(id) => {
            let id = *id;
            // Fast path: integer index into a valid array, single arena access.
            if let (Value::Integer(n), false) = (idx, vm.is_legacy_proxy(id)) {
                if let Some(o) = vm.arena.get_mut(id) {
                    if !o.invalidated {
                        if let ObjectData::Native(store) = &mut o.data {
                            if let Some(s) = store.find_mut::<crate::array::ArrayState>() {
                                let len = s.items.len();
                                let i = if *n < 0 { len as i64 + *n } else { *n };
                                if i >= 0 {
                                    let i = i as usize;
                                    if i >= s.items.len() {
                                        s.items.resize(i + 1, Value::Void);
                                    }
                                    s.items[i] = val;
                                    return Ok(LegacySetResult::Set);
                                }
                            }
                        }
                    }
                }
            }
            if vm.is_legacy_proxy(id) {
                let r = set_index_core(
                    vm,
                    &Value::Object(caller_this),
                    idx,
                    val.clone(),
                    ensure,
                    ignoreprop,
                    caller_this,
                )?;
                if r == LegacySetResult::Set {
                    return Ok(r);
                }
                let g = vm.globals;
                if caller_this != g {
                    return set_index_core(
                        vm,
                        &Value::Object(g),
                        idx,
                        val,
                        ensure,
                        ignoreprop,
                        caller_this,
                    );
                }
                return Ok(LegacySetResult::Missing);
            }
            vm.ensure_valid(id)?;
            let is_array = vm
                .arena
                .get(id)
                .map(|o| {
                    matches!(
                        &o.data,
                        ObjectData::Native(store)
                            if store.find::<crate::array::ArrayState>().is_some()
                    )
                })
                .unwrap_or(false);
            if is_array {
                crate::array::array_set_index(vm, id, idx, val)?;
                return Ok(LegacySetResult::Set);
            }
            if let Some(f) = vm.find_class_ops(id, |o| o.set_index) {
                f(vm, id, idx, val)?;
                return Ok(LegacySetResult::Set);
            }
            let key = match idx {
                Value::Integer(i) => i.to_string(),
                Value::String(s) => s.to_string(),
                Value::Void => return Ok(LegacySetResult::Missing),
                other => legacy_as_string(other)?,
            };
            set_prop_core(vm, target, &key, val, ensure, ignoreprop, caller_this)
        }
        Value::Void | Value::Integer(_) | Value::Real(_) => Err(convert_error(target, "Object")),
    }
}

fn set_index_required(
    vm: &mut Vm,
    target: &Value,
    idx: &Value,
    val: Value,
    ensure: bool,
    ignoreprop: bool,
    caller_this: ObjId,
) -> Result<(), TjsThrow> {
    match set_index_core(vm, target, idx, val, ensure, ignoreprop, caller_this)? {
        LegacySetResult::Set => Ok(()),
        LegacySetResult::Missing => Err(member_not_found(&ops::to_string(idx))),
    }
}

fn delete_member_on(
    vm: &mut Vm,
    id: ObjId,
    name: &str,
) -> Result<bool, TjsThrow> {
    let host = canonical_of(vm, id).unwrap_or(id);
    if let Some(o) = vm.arena.get_mut(host) {
        if o.props.remove(name).is_some() {
            return Ok(true);
        }
    }
    // Legacy class contexts look up super classes on DeleteMember.
    if let Some(ctx) = legacy_ctx_rc(vm, host) {
        if ctx.context_type == LegacyContextType::Class {
            let supers = legacy_super_classes(vm, &ctx)?;
            for sid in supers {
                if delete_member_on(vm, sid, name)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn delete_member(
    vm: &mut Vm,
    target: &Value,
    name: &str,
    caller_this: ObjId,
) -> Result<bool, TjsThrow> {
    match target {
        Value::Object(id) => {
            let id = *id;
            if vm.is_legacy_proxy(id) {
                if delete_member_on(vm, caller_this, name)? {
                    return Ok(true);
                }
                let g = vm.globals;
                if caller_this != g {
                    return delete_member_on(vm, g, name);
                }
                return Ok(false);
            }
            vm.ensure_valid(id)?;
            if let Some(f) = vm.find_class_ops(id, |o| o.delete_index) {
                // native delete-by-index fallback for named members
                if let Ok(b) = f(vm, id, &Value::string(name.to_string())) {
                    if b {
                        return Ok(true);
                    }
                }
            }
            delete_member_on(vm, id, name)
        }
        Value::Null => Err(null_access()),
        Value::Void | Value::Integer(_) | Value::Real(_) | Value::String(_) | Value::Octet(_) => {
            Err(convert_error(target, "Object"))
        }
    }
}

pub(crate) fn legacy_super_classes(vm: &mut Vm, ctx: &Rc<LegacyContext>) -> Result<Vec<ObjId>, TjsThrow> {
    let Some(sg_id) = ctx.super_getter else {
        return Ok(Vec::new());
    };
    let Some(sg_ctx) = legacy_ctx_rc(vm, sg_id) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    // The super-class getter start offsets live on the getter context itself
    // (reference `SuperClassGetter->SuperClassGetterPointer`).
    for &ptr in sg_ctx.sc_getter_ptrs.iter().rev() {
        let res = exec_legacy(
            vm,
            sg_ctx.clone(),
            None,
            Vec::new(),
            ptr.max(0) as usize,
            Some(sg_id),
        )?;
        match res {
            Value::Object(id) => out.push(id),
            Value::Null => {}
            other => {
                return Err(TjsThrow::error(format!(
                    "the expression after 'extends' must evaluate to an object (got {})",
                    ops::type_of(&other)
                )))
            }
        }
    }
    Ok(out)
}

fn default_prop_get(
    vm: &mut Vm,
    value: &Value,
    caller_this: ObjId,
) -> Result<Value, TjsThrow> {
    vm.default_prop_get_value(value, caller_this)
}

fn default_prop_set(
    vm: &mut Vm,
    target: &Value,
    caller_this: ObjId,
    val: Value,
) -> Result<(), TjsThrow> {
    vm.default_prop_set_value(target, caller_this, val)
}

// ---------------------------------------------------------------------------
// Calls / construction / register-member helpers
// ---------------------------------------------------------------------------

fn apply_out_writes_to_slots(
    regs: &mut LegacyRunState,
    slots: &[Option<i32>],
    writes: Vec<(usize, Value)>,
) -> Result<(), TjsThrow> {
    for (idx, v) in writes {
        if let Some(Some(reg)) = slots.get(idx) {
            if *reg != 0 {
                regs.set(*reg, v)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn trace_method_enabled(name: &str) -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| {
        std::env::var("KRKR_RS_TRACE_METHODS")
            .map(|p| !p.is_empty())
            .unwrap_or(false)
    }) {
        return false;
    }
    static PAT: OnceLock<Vec<String>> = OnceLock::new();
    PAT.get_or_init(|| {
        std::env::var("KRKR_RS_TRACE_METHODS")
            .ok()
            .map(|p| p.split(',').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect())
            .unwrap_or_default()
    })
    .iter()
    .any(|p| p == name)
}

fn call_member_explicit(
    vm: &mut Vm,
    receiver: &Value,
    name: &str,
    args: Vec<Value>,
    explicit_this: ObjId,
    default_this_override: Option<ObjId>,
) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
    // A self-bound reference (e.g. `Layer.font`) stands for its target object.
    let receiver_deref;
    let receiver = match receiver {
        Value::Object(id) => match vm.self_bound_target(*id) {
            Some(t) => {
                receiver_deref = Value::Object(t);
                &receiver_deref
            }
            None => receiver,
        },
        _ => receiver,
    };
    if trace_method_enabled(name) {
        let mut info = String::new();
        if let Value::Object(id) = receiver {
            if let Some(o) = vm.arena.get(*id) {
                info = format!(" cls={:?}", o.class_names);
            }
        }
        eprintln!("[call] {} argc={} this={:?} recv={:?}{}", name, args.len(), explicit_this, receiver, info);
    }
    match receiver {
        Value::Object(id) => {
            let id = *id;
            vm.ensure_valid(id)?;
            if vm.is_legacy_proxy(id) {
                // Proxy FuncCall: look up the member on `this` first, then on
                // the global object (reference tTJSObjectProxy::FuncCall only
                // falls back when the *member lookup* reports MEMBERNOTFOUND,
                // never when the called function itself throws). A CallMissing
                // object invokes its `missing` hook during lookup and still
                // reports MEMBERNOTFOUND when the hook does not handle the
                // name, so it must not short-circuit the global fallback.
                let g = vm.globals;
                let mut candidates = vec![explicit_this];
                if explicit_this != g {
                    candidates.push(g);
                }
                for target in candidates {
                    let own_only =
                        target == explicit_this && vm.legacy_in_class_init(explicit_this);
                    let resolved = if own_only {
                        vm.resolve_own_member(target, name).is_some()
                    } else {
                        vm.resolve_member(target, name)?.is_some()
                    };
                    let has_class_get_member =
                        vm.find_class_ops(target, |o| o.get_member).is_some();
                    if resolved || has_class_get_member {
                        return call_member_explicit(
                            vm,
                            &Value::Object(target),
                            name,
                            args,
                            explicit_this,
                            Some(explicit_this),
                        );
                    }
                    if !own_only {
                        if let Some(v) = vm.missing_get(target, name)? {
                            return vm.call_value_out(v, Some(explicit_this), args);
                        }
                    }
                }
                return Err(member_not_found(name));
            }
            let default_this = if let Some(t) = default_this_override {
                t
            } else if vm.is_class_object(id) {
                explicit_this
            } else {
                id
            };
            if let Some(num) = parse_array_index_name(name) {
                if vm.is_instance_of_named(&Value::Object(id), "Array") {
                    let val = vm
                        .array_items(id)
                        .and_then(|items| {
                            let len = items.len() as i64;
                            let i = if num < 0 { len + num } else { num };
                            if i < 0 || i >= len {
                                Some(Value::Void)
                            } else {
                                Some(items[i as usize].clone())
                            }
                        })
                        .unwrap_or(Value::Void);
                    return match val {
                        Value::Void | Value::Null => Err(TjsThrow::error(format!(
                            "property '{}' not found or not callable",
                            name
                        ))),
                        Value::Object(_) => {
                            if let Some((pctx, pthis)) = legacy_property_getter_info(vm, &val) {
                                let prop_this = pthis.unwrap_or(explicit_this);
                                let f = call_legacy_property_get(vm, &pctx, prop_this)?;
                                return vm.call_value_out(f, Some(prop_this), args);
                            }
                            if let Value::Object(pid) = &val {
                                if vm.is_property_object(*pid) {
                                    let prop_this =
                                        vm.property_object_this(*pid).unwrap_or(explicit_this);
                                    let f = vm.property_object_get(*pid, prop_this)?;
                                    return vm.call_value_out(f, Some(prop_this), args);
                                }
                            }
                            vm.call_value_out(val, Some(explicit_this), args)
                        }
                        _ => Err(TjsThrow::error(format!(
                            "property '{}' not found or not callable",
                            name
                        ))),
                    };
                }
            }
            if let Some(hit) = vm.resolve_member(id, name)? {
                match hit.slot {
                    PropSlot::Data(v) => {
                        if let Some((pctx, pthis)) = legacy_property_getter_info(vm, &v) {
                            let prop_this = pthis.unwrap_or(default_this);
                            let f = call_legacy_property_get(vm, &pctx, prop_this)?;
                            let (r, w) = vm.call_value_out(f, Some(prop_this), args)?;
                            return Ok((r, w));
                        }
                        if let Value::Object(pid) = &v {
                            if vm.is_property_object(*pid) {
                                let prop_this = vm.property_object_this(*pid).unwrap_or(default_this);
                                let f = vm.property_object_get(*pid, prop_this)?;
                                let (r, w) = vm.call_value_out(f, Some(prop_this), args)?;
                                return Ok((r, w));
                            }
                        }
                        let (r, w) = vm.call_value_out(v, Some(default_this), args)?;
                        return Ok((r, w));
                    }
                    _ => {
                        return vm.call_method_out(receiver.clone(), name, args);
                    }
                }
            }
            // missing hook / error path (also handles computed native members).
            vm.call_method_out(receiver.clone(), name, args)
        }
        Value::String(_) | Value::Octet(_) => {
            vm.call_method_out(receiver.clone(), name, args)
        }
        Value::Null => Err(null_access()),
        _ => Err(convert_error(receiver, "Object")),
    }
}

fn call_function_explicit(
    vm: &mut Vm,
    callee: &Value,
    args: Vec<Value>,
    caller_this: ObjId,
) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
    match callee {
        Value::Object(_) => vm.call_value_out(callee.clone(), Some(caller_this), args),
        Value::Null => Err(null_access()),
        _ => Err(convert_error(callee, "Object")),
    }
}

/// If the object is a directly callable legacy script closure (not a class,
/// top-level, property holder or property object), return its context and
/// binding information for the legacy VM's direct-call fast path.
fn fast_legacy_closure_info(
    vm: &Vm,
    fid: ObjId,
) -> Option<(Rc<LegacyContext>, Option<ObjId>, Option<ObjId>)> {
    let o = vm.arena.get(fid)?;
    if o.invalidated {
        return None;
    }
    match &o.data {
        ObjectData::Closure(fo) => match &fo.code {
            FunctionCode::Legacy(ctx)
                if matches!(
                    ctx.context_type,
                    LegacyContextType::Function
                        | LegacyContextType::ExprFunction
                        | LegacyContextType::PropertyGetter
                        | LegacyContextType::PropertySetter
                ) =>
            {
                Some((ctx.clone(), fo.this_obj, fo.canonical))
            }
            _ => None,
        },
        _ => None,
    }
}

fn expand_array_for_call(vm: &Vm, v: &Value) -> Result<Vec<Value>, TjsThrow> {
    match v {
        Value::Object(id) => vm
            .array_items(*id)
            .ok_or_else(|| TjsThrow::error("Array required for argument expansion")),
        _ => Err(TjsThrow::error("Array required for argument expansion")),
    }
}

// ---------------------------------------------------------------------------
// Register-machine execution
// ---------------------------------------------------------------------------

struct LegacyRunState {
    regs: Vec<Value>,
    base: usize,
}

impl LegacyRunState {
    #[cold]
    fn reg_out_of_range(reg: i32) -> TjsThrow {
        TjsThrow::error(format!("legacy VM register %{} out of range", reg))
    }

    #[inline(always)]
    fn idx(&self, reg: i32) -> Result<usize, TjsThrow> {
        let i = self.base as isize + reg as isize;
        if i < 0 {
            return Err(Self::reg_out_of_range(reg));
        }
        Ok(i as usize)
    }

    // The reference VM allocates register frames from a large pool without
    // bounds checks, and some compiled class contexts touch one register past
    // their declared frame; grow lazily with void slots to match that slack.
    #[inline(always)]
    fn get(&self, reg: i32) -> Result<Value, TjsThrow> {
        let i = self.idx(reg)?;
        if i < self.regs.len() {
            Ok(self.regs[i].clone())
        } else {
            Ok(Value::Void)
        }
    }

    #[inline(always)]
    fn set(&mut self, reg: i32, v: Value) -> Result<(), TjsThrow> {
        let i = self.idx(reg)?;
        if i >= self.regs.len() {
            self.regs.resize(i + 1, Value::Void);
        }
        self.regs[i] = v;
        Ok(())
    }

    fn clear(&mut self, reg: i32) -> Result<(), TjsThrow> {
        self.set(reg, Value::Void)
    }

    #[inline(always)]
    fn truthy(&self, reg: i32) -> Result<bool, TjsThrow> {
        let i = self.idx(reg)?;
        Ok(self.regs.get(i).map(legacy_truthy).unwrap_or(false))
    }

    #[inline(always)]
    fn loose_eq(&self, a: i32, b: i32) -> Result<bool, TjsThrow> {
        let i = self.idx(a)?;
        let j = self.idx(b)?;
        match (self.regs.get(i), self.regs.get(j)) {
            (Some(x), Some(y)) => Ok(ops::loose_eq(x, y)),
            (Some(x), None) => Ok(ops::loose_eq(x, &Value::Void)),
            (None, Some(y)) => Ok(ops::loose_eq(&Value::Void, y)),
            (None, None) => Ok(ops::loose_eq(&Value::Void, &Value::Void)),
        }
    }

    #[inline(always)]
    fn strict_eq(&self, a: i32, b: i32) -> Result<bool, TjsThrow> {
        let i = self.idx(a)?;
        let j = self.idx(b)?;
        match (self.regs.get(i), self.regs.get(j)) {
            (Some(x), Some(y)) => Ok(ops::strict_eq(x, y)),
            (Some(x), None) => Ok(ops::strict_eq(x, &Value::Void)),
            (None, Some(y)) => Ok(ops::strict_eq(&Value::Void, y)),
            (None, None) => Ok(ops::strict_eq(&Value::Void, &Value::Void)),
        }
    }

    #[inline(always)]
    fn cmp_lt(&self, a: i32, b: i32) -> Result<bool, TjsThrow> {
        let i = self.idx(a)?;
        let j = self.idx(b)?;
        match (self.regs.get(i), self.regs.get(j)) {
            (Some(x), Some(y)) => legacy_cmp_lt(x, y),
            (Some(x), None) => legacy_cmp_lt(x, &Value::Void),
            (None, Some(y)) => legacy_cmp_lt(&Value::Void, y),
            (None, None) => legacy_cmp_lt(&Value::Void, &Value::Void),
        }
    }

    #[inline(always)]
    fn cmp_gt(&self, a: i32, b: i32) -> Result<bool, TjsThrow> {
        let i = self.idx(a)?;
        let j = self.idx(b)?;
        match (self.regs.get(i), self.regs.get(j)) {
            (Some(x), Some(y)) => legacy_cmp_gt(x, y),
            (Some(x), None) => legacy_cmp_gt(x, &Value::Void),
            (None, Some(y)) => legacy_cmp_gt(&Value::Void, y),
            (None, None) => legacy_cmp_gt(&Value::Void, &Value::Void),
        }
    }
}

struct LegacyRun<'a> {
    vm: &'a mut Vm,
    ctx: Rc<LegacyContext>,
    regs: LegacyRunState,
    this_obj: Option<ObjId>,
    this_id: ObjId,
    args: Vec<Value>,
    flag: bool,
    result: Option<Value>,
    self_obj: Option<ObjId>,
    try_depth: usize,
}

enum LegacyOutcome {
    Next(usize),
    Return(Value),
}

fn ctx_data_str<'a>(ctx: &'a LegacyContext, idx: i32) -> Result<&'a str, TjsThrow> {
    if idx < 0 || idx as usize >= ctx.data.len() {
        return Err(TjsThrow::error("legacy VM data index out of range"));
    }
    match &ctx.data[idx as usize] {
        Value::String(s) => Ok(s),
        _ => Err(TjsThrow::error("legacy VM data is not a string")),
    }
}

fn context_exception_object(vm: &mut Vm, err: TjsThrow) -> Value {
    crate::exception::exception_object_value(vm, err)
}

/// Fuse a compare/TT/TF flag producer with an immediately following
/// JF/JNF conditional branch (legacy bytecode keeps the branch separate).
#[inline(always)]
fn legacy_cond_jump_w(next_op: i32, off: i32, next_pc: usize, flag: bool) -> usize {
    if next_op == 15 || next_op == 16 {
        let take = if next_op == 15 { flag } else { !flag };
        if take {
            (next_pc as isize + off as isize) as usize
        } else {
            next_pc + 2
        }
    } else {
        next_pc
    }
}
impl<'a> LegacyRun<'a> {
    fn caller_this(&self) -> ObjId {
        self.this_id
    }

    #[inline(always)]
    fn reg_bin_op(&mut self, group: u8, dst: i32, src: i32) -> Result<(), TjsThrow> {
        let di = self.regs.idx(dst)?;
        let si = self.regs.idx(src)?;
        // Fast paths: operate directly on register slots without cloning.
        if di < self.regs.regs.len() && si < self.regs.regs.len() {
            match (&self.regs.regs[di], &self.regs.regs[si]) {
                (Value::Integer(a), Value::Integer(b)) => {
                    let (a, b) = (*a, *b);
                    let fast = match group {
                        4 => Some(Value::Integer(a | b)),
                        5 => Some(Value::Integer(a ^ b)),
                        6 => Some(Value::Integer(a & b)),
                        7 => Some(Value::Integer(a.wrapping_shr((b & 63) as u32))),
                        8 => Some(Value::Integer(a.wrapping_shl((b & 63) as u32))),
                        9 => Some(Value::Integer(((a as u64) >> ((b & 63) as u32)) as i64)),
                        10 => Some(Value::Integer(a.wrapping_add(b))),
                        11 => Some(Value::Integer(a.wrapping_sub(b))),
                        12 => {
                            if b == 0 {
                                return Err(TjsThrow::error("division by zero"));
                            }
                            Some(Value::Integer(a.wrapping_rem(b)))
                        }
                        13 => Some(Value::Real(a as f64 / b as f64)),
                        14 => {
                            if b == 0 {
                                return Err(TjsThrow::error("division by zero"));
                            }
                            Some(Value::Integer(a.wrapping_div(b)))
                        }
                        15 => Some(Value::Integer(a.wrapping_mul(b))),
                        _ => None,
                    };
                    if let Some(r) = fast {
                        self.regs.regs[di] = r;
                        return Ok(());
                    }
                }
                (Value::Real(a), Value::Real(b)) => {
                    let (a, b) = (*a, *b);
                    let fast = match group {
                        10 => Some(Value::Real(a + b)),
                        11 => Some(Value::Real(a - b)),
                        13 => Some(Value::Real(a / b)),
                        15 => Some(Value::Real(a * b)),
                        _ => None,
                    };
                    if let Some(r) = fast {
                        self.regs.regs[di] = r;
                        return Ok(());
                    }
                }
                (Value::Integer(a), Value::Real(b)) => {
                    let (a, b) = (*a as f64, *b);
                    let fast = match group {
                        10 => Some(Value::Real(a + b)),
                        11 => Some(Value::Real(a - b)),
                        13 => Some(Value::Real(a / b)),
                        15 => Some(Value::Real(a * b)),
                        _ => None,
                    };
                    if let Some(r) = fast {
                        self.regs.regs[di] = r;
                        return Ok(());
                    }
                }
                (Value::Real(a), Value::Integer(b)) => {
                    let (a, b) = (*a, *b as f64);
                    let fast = match group {
                        10 => Some(Value::Real(a + b)),
                        11 => Some(Value::Real(a - b)),
                        13 => Some(Value::Real(a / b)),
                        15 => Some(Value::Real(a * b)),
                        _ => None,
                    };
                    if let Some(r) = fast {
                        self.regs.regs[di] = r;
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        let a = self.regs.get(dst)?;
        let b = self.regs.get(src)?;
        let r = apply_op_group(group, &a, Some(&b))?;
        self.regs.set(dst, r)
    }

    fn operate_property_direct(
        &mut self,
        res: i32,
        obj_reg: i32,
        data_idx: i32,
        group: u8,
        rhs_reg: Option<i32>,
    ) -> Result<(), TjsThrow> {
        let obj = self.regs.get(obj_reg)?;
        let ctx = self.ctx.clone();
        let name = ctx_data_str(&ctx, data_idx)?;
        let rhs = match rhs_reg {
            Some(r) => Some(self.regs.get(r)?),
            None => None,
        };
        if let Value::Object(id) = &obj {
            let id = *id;
            if !self.vm.is_legacy_proxy(id)
                && !self.vm.is_prop_sticky(id, name)
                && (self.vm.call_missing.is_empty() || !self.vm.call_missing.contains(&id))
            {
                if let Some(o) = self.vm.arena.get_mut(id) {
                    if !o.invalidated {
                        if let Some(slot) = o.props.get_mut(name) {
                            if let PropSlot::Data(v) = slot {
                                if !matches!(v, Value::Object(_)) {
                                    let new = apply_op_group(group, v, rhs.as_ref())?;
                                    *v = new.clone();
                                    if res != 0 {
                                        self.regs.set(res, new)?;
                                    }
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
        }
        let new = self.operate_member_value(&obj, MemberKey::Name(&name), group, rhs)?;
        if res != 0 {
            self.regs.set(res, new)?;
        }
        Ok(())
    }

    fn operate_property_indirect(
        &mut self,
        res: i32,
        obj_reg: i32,
        idx_reg: i32,
        group: u8,
        rhs_reg: Option<i32>,
    ) -> Result<(), TjsThrow> {
        let obj = self.regs.get(obj_reg)?;
        let idx = self.regs.get(idx_reg)?;
        let rhs = match rhs_reg {
            Some(r) => Some(self.regs.get(r)?),
            None => None,
        };
        let new = match &idx {
            Value::Integer(_) => {
                self.operate_index_value(&obj, &idx, group, rhs)?
            }
            other => {
                if let Some(name) = legacy_as_string_opt(other)? {
                    self.operate_member_value(&obj, MemberKey::Name(&name), group, rhs)?
                } else {
                    self.operate_member_value(&obj, MemberKey::Default, group, rhs)?
                }
            }
        };
        if res != 0 {
            self.regs.set(res, new)?;
        }
        Ok(())
    }

    fn operate_property_default(
        &mut self,
        res: i32,
        obj_reg: i32,
        group: u8,
        rhs_reg: Option<i32>,
    ) -> Result<(), TjsThrow> {
        let obj = self.regs.get(obj_reg)?;
        let rhs = match rhs_reg {
            Some(r) => Some(self.regs.get(r)?),
            None => None,
        };
        let cur = default_prop_get(self.vm, &obj, self.caller_this())?;
        let new = apply_op_group(group, &cur, rhs.as_ref())?;
        default_prop_set(self.vm, &obj, self.caller_this(), new.clone())?;
        if res != 0 {
            self.regs.set(res, new)?;
        }
        Ok(())
    }

    fn operate_member_value(
        &mut self,
        obj: &Value,
        key: MemberKey<'_>,
        group: u8,
        rhs: Option<Value>,
    ) -> Result<Value, TjsThrow> {
        match obj {
            Value::Object(id) if self.vm.is_legacy_proxy(*id) => {
                let caller = self.caller_this();
                match self.operate_member_on_id(&Value::Object(caller), key, group, rhs.clone(), caller) {
                    Ok(Some(v)) => return Ok(v),
                    Ok(None) => {}
                    Err(e) => return Err(e),
                }
                let g = self.vm.globals;
                if caller != g {
                    if let Some(v) = self.operate_member_on_id(&Value::Object(g), key, group, rhs, caller)? {
                        return Ok(v);
                    }
                }
                Err(TjsThrow::error("member does not exist"))
            }
            _ => {
                let caller = self.caller_this();
                match self.operate_member_on_id(obj, key, group, rhs, caller)? {
                    Some(v) => Ok(v),
                    None => Err(match key {
                        MemberKey::Name(n) => member_not_found(n),
                        _ => TjsThrow::error("member does not exist"),
                    }),
                }
            }
        }
    }

    fn operate_member_on_id(
        &mut self,
        obj: &Value,
        key: MemberKey<'_>,
        group: u8,
        rhs: Option<Value>,
        caller: ObjId,
    ) -> Result<Option<Value>, TjsThrow> {
        match key {
            MemberKey::Default => {
                let cur = default_prop_get(self.vm, obj, caller)?;
                let new = apply_op_group(group, &cur, rhs.as_ref())?;
                default_prop_set(self.vm, obj, caller, new.clone())?;
                Ok(Some(new))
            }
            MemberKey::Name(name) => {
                // Fast path: own scalar data slot on a valid, ordinary object.
                // Compound member arithmetic (obj.x += y / obj.x++) is the
                // hottest property path in game scripts; the generic path
                // resolves the member twice and round-trips through PropGet /
                // PropSet helpers.
                if let Value::Object(id) = obj {
                    let id = *id;
                    let eligible = !self.vm.is_legacy_proxy(id)
                        && !self.vm.is_prop_sticky(id, name)
                        && (self.vm.call_missing.is_empty() || !self.vm.call_missing.contains(&id));
                    if eligible {
                        let mut missing = false;
                        if let Some(o) = self.vm.arena.get_mut(id) {
                            if !o.invalidated {
                                if let Some(slot) = o.props.get_mut(name) {
                                    if let PropSlot::Data(v) = slot {
                                        if !matches!(v, Value::Object(_)) {
                                            let new = apply_op_group(group, v, rhs.as_ref())?;
                                            *v = new.clone();
                                            return Ok(Some(new));
                                        }
                                    }
                                } else {
                                    missing = true;
                                }
                            }
                        }
                        // Dictionary missing property: get yields void and the
                        // set ensures creation.
                        if missing && self.vm.is_dictionary_object(id) {
                            let new = apply_op_group(group, &Value::Void, rhs.as_ref())?;
                            if let Some(o) = self.vm.arena.get_mut(id) {
                                o.props.insert(name.to_string(), PropSlot::Data(new.clone()));
                            }
                            return Ok(Some(new));
                        }
                    }
                }
                let is_dict = matches!(obj, Value::Object(id) if self.vm.is_dictionary_object(*id));
                let existing = match obj {
                    Value::Object(id) => self.vm.resolve_member(*id, name)?.is_some(),
                    _ => false,
                };
                let (cur, ensure) = match get_prop_opt(self.vm, obj, name, false, caller)? {
                    Some(v) => (v, is_dict && !existing),
                    None => {
                        if is_dict {
                            (Value::Void, true)
                        } else {
                            return Ok(None);
                        }
                    }
                };
                let new = apply_op_group(group, &cur, rhs.as_ref())?;
                set_prop_required(self.vm, obj, name, new.clone(), ensure, false, caller)?;
                Ok(Some(new))
            }
        }
    }

    fn operate_index_value(
        &mut self,
        obj: &Value,
        idx: &Value,
        group: u8,
        rhs: Option<Value>,
    ) -> Result<Value, TjsThrow> {
        let caller = self.caller_this();
        if let Value::Object(id) = obj {
            if self.vm.is_legacy_proxy(*id) {
                if let Some(v) = self.operate_index_on(obj, idx, group, rhs.clone(), caller, true)? {
                    return Ok(v);
                }
                let g = self.vm.globals;
                if caller != g {
                    if let Some(v) = self.operate_index_on(&Value::Object(g), idx, group, rhs, caller, true)? {
                        return Ok(v);
                    }
                }
                return Err(TjsThrow::error("member does not exist"));
            }
        }
        self.operate_index_on(obj, idx, group, rhs, caller, false)?
            .ok_or_else(|| member_not_found(&ops::to_string(idx)))
    }

    fn operate_index_on(
        &mut self,
        obj: &Value,
        idx: &Value,
        group: u8,
        rhs: Option<Value>,
        caller: ObjId,
        _is_proxy_branch: bool,
    ) -> Result<Option<Value>, TjsThrow> {
        let cur = match get_index_opt(self.vm, obj, idx, false, caller)? {
            Some(v) => v,
            None => return Ok(None),
        };
        let mut ensure = false;
        if let Value::Object(id) = obj {
            if self.vm.is_dictionary_object(*id) {
                let key = match idx {
                    Value::Integer(i) => i.to_string(),
                    Value::String(s) => s.to_string(),
                    other => ops::to_string(other),
                };
                ensure = self.vm.resolve_member(*id, &key)?.is_none();
            }
        }
        let new = apply_op_group(group, &cur, rhs.as_ref())?;
        set_index_required(self.vm, obj, idx, new.clone(), ensure, false, caller)?;
        Ok(Some(new))
    }

    fn collect_call_args(
        &mut self,
        code: &[i32],
        argc_pos: usize,
    ) -> Result<(Vec<Value>, Vec<Option<i32>>, usize), TjsThrow> {
        if argc_pos >= code.len() {
            return Err(TjsThrow::error("legacy VM truncated call instruction"));
        }
        let argc = code[argc_pos];
        if argc >= 0 {
            let n = argc as usize;
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            if args.capacity() < n {
                args.reserve(n);
            }
            let mut slots = self.vm.legacy_slot_pool.pop().unwrap_or_default();
            slots.clear();
            if slots.capacity() < n {
                slots.reserve(n);
            }
            for i in 0..n {
                let reg = *code
                    .get(argc_pos + 1 + i)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated call args"))?;
                args.push(self.regs.get(reg)?);
                slots.push(Some(reg));
            }
            return Ok((args, slots, n + 1));
        }
        if argc == -1 {
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            args.extend_from_slice(&self.args);
            let mut slots = self.vm.legacy_slot_pool.pop().unwrap_or_default();
            slots.clear();
            slots.resize(args.len(), None);
            return Ok((args, slots, 1));
        }
        if argc == -2 {
            let fat = *code
                .get(argc_pos + 1)
                .ok_or_else(|| TjsThrow::error("legacy VM truncated fat args"))?;
            if fat < 0 {
                return Err(TjsThrow::error("legacy VM negative fat arg count"));
            }
            let fat = fat as usize;
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            let mut slots = self.vm.legacy_slot_pool.pop().unwrap_or_default();
            slots.clear();
            for i in 0..fat {
                let e = argc_pos + 2 + i * 2;
                let ty = *code
                    .get(e)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated fat arg entry"))?;
                let operand = *code
                    .get(e + 1)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated fat arg entry"))?;
                match ty {
                    0 => {
                        args.push(self.regs.get(operand)?);
                        slots.push(Some(operand));
                    }
                    1 => {
                        let arr = self.regs.get(operand)?;
                        for item in expand_array_for_call(self.vm, &arr)? {
                            args.push(item);
                            slots.push(None);
                        }
                    }
                    2 => {
                        let base = self.ctx.unnamed_arg_array_base.max(0) as usize;
                        if base < self.args.len() {
                            for item in &self.args[base..] {
                                args.push(item.clone());
                                slots.push(None);
                            }
                        }
                    }
                    _ => return Err(TjsThrow::error("legacy VM unknown fat arg type")),
                }
            }
            return Ok((args, slots, fat * 2 + 2));
        }
        Err(TjsThrow::error("legacy VM invalid argument count"))
    }

    /// Collect call arguments without the out-argument slot table. Used for
    /// direct script-closure calls where no native out-argument writeback can
    /// happen.
    fn collect_call_args_no_slots(
        &mut self,
        code: &[i32],
        argc_pos: usize,
    ) -> Result<(Vec<Value>, usize), TjsThrow> {
        if argc_pos >= code.len() {
            return Err(TjsThrow::error("legacy VM truncated call instruction"));
        }
        let argc = code[argc_pos];
        if argc >= 0 {
            let n = argc as usize;
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            if args.capacity() < n {
                args.reserve(n);
            }
            let base_i = self.regs.base as isize;
            let len = self.regs.regs.len();
            for i in 0..n {
                let reg = *code
                    .get(argc_pos + 1 + i)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated call args"))?;
                let slot = base_i + reg as isize;
                if slot >= 0 && (slot as usize) < len {
                    args.push(self.regs.regs[slot as usize].clone());
                } else {
                    args.push(self.regs.get(reg)?);
                }
            }
            return Ok((args, n + 1));
        }
        if argc == -1 {
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            args.extend_from_slice(&self.args);
            return Ok((args, 1));
        }
        if argc == -2 {
            let fat = *code
                .get(argc_pos + 1)
                .ok_or_else(|| TjsThrow::error("legacy VM truncated fat args"))?;
            if fat < 0 {
                return Err(TjsThrow::error("legacy VM negative fat arg count"));
            }
            let fat = fat as usize;
            let mut args = self.vm.arg_pool.pop().unwrap_or_default();
            args.clear();
            for i in 0..fat {
                let e = argc_pos + 2 + i * 2;
                let ty = *code
                    .get(e)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated fat arg entry"))?;
                let operand = *code
                    .get(e + 1)
                    .ok_or_else(|| TjsThrow::error("legacy VM truncated fat arg entry"))?;
                match ty {
                    0 => args.push(self.regs.get(operand)?),
                    1 => {
                        let arr = self.regs.get(operand)?;
                        for item in expand_array_for_call(self.vm, &arr)? {
                            args.push(item);
                        }
                    }
                    2 => {
                        let base = self.ctx.unnamed_arg_array_base.max(0) as usize;
                        if base < self.args.len() {
                            args.extend_from_slice(&self.args[base..]);
                        }
                    }
                    _ => return Err(TjsThrow::error("legacy VM unknown fat arg type")),
                }
            }
            return Ok((args, fat * 2 + 2));
        }
        Err(TjsThrow::error("legacy VM invalid argument count"))
    }

    fn run(&mut self, start_ip: usize) -> Result<LegacyOutcome, TjsThrow> {
        let ctx_local = self.ctx.clone();
        let code = &ctx_local.code;
        let mut pc = start_ip;
        loop {
            if pc >= ctx_local.code_real_len {
                return Err(TjsThrow::error(format!(
                    "legacy VM code overrun in {} ({}:{})",
                    self.ctx.name, self.ctx.source_name, pc
                )));
            }
            let (w0, w1, w2, w3, w4) = match code.get(pc..pc + 5) {
                Some(&[a, b, c, d, e]) => (a, b, c, d, e),
                _ => {
                    return Err(TjsThrow::error(format!(
                        "legacy VM truncated instruction in {} ({}:{})",
                        self.ctx.name, self.ctx.source_name, pc
                    )))
                }
            };
            let op = w0;
            match op {
                0 => {
                    // NOP
                    pc += 1;
                }
                1 => {
                    // CONST reg, data
                    let reg = w1;
                    let di = w2;
                    if di < 0 || di as usize >= ctx_local.data.len() {
                        return Err(TjsThrow::error("legacy VM data index out of range"));
                    }
                    let v = ctx_local.data[di as usize].clone();
                    let slot = self.regs.base as isize + reg as isize;
                    if slot >= 0 && (slot as usize) < self.regs.regs.len() {
                        self.regs.regs[slot as usize] = v;
                    } else {
                        self.regs.set(reg, v)?;
                    }
                    pc += 3;
                }
                2 => {
                    // CP
                    let dst = w1;
                    let src = w2;
                    let di = self.regs.base as isize + dst as isize;
                    let si = self.regs.base as isize + src as isize;
                    let len = self.regs.regs.len();
                    if di >= 0 && si >= 0 && (di as usize) < len && (si as usize) < len {
                        let v = self.regs.regs[si as usize].clone();
                        self.regs.regs[di as usize] = v;
                    } else {
                        let v = self.regs.get(src)?;
                        self.regs.set(dst, v)?;
                    }
                    pc += 3;
                }
                3 => {
                    // CL
                    let reg = w1;
                    self.regs.clear(reg)?;
                    pc += 2;
                }
                4 => {
                    // CCL reg, count
                    let reg = w1;
                    let count = w2;
                    for k in 0..count.max(0) {
                        self.regs.clear(reg + k)?;
                    }
                    pc += 3;
                }
                5 => {
                    // TT
                    self.flag = self.regs.truthy(w1)?;
                    pc = legacy_cond_jump_w(w2, w3, pc + 2, self.flag);
                }
                6 => {
                    // TF
                    self.flag = !self.regs.truthy(w1)?;
                    pc = legacy_cond_jump_w(w2, w3, pc + 2, self.flag);
                }
                7 => {
                    // CEQ
                    self.flag = self.regs.loose_eq(w1, w2)?;
                    pc = legacy_cond_jump_w(w3, w4, pc + 3, self.flag);
                }
                8 => {
                    // CDEQ
                    self.flag = self.regs.strict_eq(w1, w2)?;
                    pc = legacy_cond_jump_w(w3, w4, pc + 3, self.flag);
                }
                9 => {
                    // CLT: a < b (reference GreaterThan name)
                    self.flag = self.regs.cmp_lt(w1, w2)?;
                    pc = legacy_cond_jump_w(w3, w4, pc + 3, self.flag);
                }
                10 => {
                    // CGT: a > b
                    self.flag = self.regs.cmp_gt(w1, w2)?;
                    pc = legacy_cond_jump_w(w3, w4, pc + 3, self.flag);
                }
                11 => {
                    // SETF
                    let f = self.flag;
                    self.regs.set(w1, Value::bool(f))?;
                    pc += 2;
                }
                12 => {
                    // SETNF
                    let f = !self.flag;
                    self.regs.set(w1, Value::bool(f))?;
                    pc += 2;
                }
                13 => {
                    // LNOT
                    let b = self.regs.truthy(w1)?;
                    self.regs.set(w1, Value::bool(!b))?;
                    pc += 2;
                }
                14 => {
                    // NF
                    self.flag = !self.flag;
                    pc += 1;
                }
                15 => {
                    // JF
                    let off = w1;
                    if self.flag {
                        pc = (pc as isize + off as isize) as usize;
                    } else {
                        pc += 2;
                    }
                }
                16 => {
                    // JNF
                    let off = w1;
                    if !self.flag {
                        pc = (pc as isize + off as isize) as usize;
                    } else {
                        pc += 2;
                    }
                }
                17 => {
                    // JMP
                    let off = w1;
                    pc = (pc as isize + off as isize) as usize;
                }
                18..=81 => {
                    // INC/DEC and binary operations (normal/PD/PI/P).
                    let rel = op - 18;
                    let group = (rel / 4) as u8;
                    let variant = rel % 4;
                    if group <= 1 {
                        // INC/DEC
                        match variant {
                            0 => {
                                let reg = w1;
                                let delta = if group == 0 { 1 } else { -1 };
                                let slot = self.regs.idx(reg)?;
                                match self.regs.regs.get_mut(slot) {
                                    Some(Value::Integer(n)) => {
                                        *n = n.wrapping_add(delta);
                                    }
                                    _ => {
                                        let v = self.regs.get(reg)?;
                                        let nv = legacy_increment(&v, delta)?;
                                        self.regs.set(reg, nv)?;
                                    }
                                }
                                pc += 2;
                            }
                            1 => {
                                // PD: res, obj, data
                                self.operate_property_direct(
                                    w1,
                                    w2,
                                    w3,
                                    group,
                                    None,
                                )?;
                                pc += 4;
                            }
                            2 => {
                                // PI: res, obj, idx
                                self.operate_property_indirect(
                                    w1,
                                    w2,
                                    w3,
                                    group,
                                    None,
                                )?;
                                pc += 4;
                            }
                            _ => {
                                // P: res, obj
                                self.operate_property_default(w1, w2, group, None)?;
                                pc += 3;
                            }
                        }
                    } else {
                        match variant {
                            0 => {
                                let dst = w1;
                                let src = w2;
                                self.reg_bin_op(group, dst, src)?;
                                pc += 3;
                            }
                            1 => {
                                // PD: res, obj, data, rhs
                                self.operate_property_direct(
                                    w1,
                                    w2,
                                    w3,
                                    group,
                                    Some(w4),
                                )?;
                                pc += 5;
                            }
                            2 => {
                                // PI: res, obj, idx, rhs
                                self.operate_property_indirect(
                                    w1,
                                    w2,
                                    w3,
                                    group,
                                    Some(w4),
                                )?;
                                pc += 5;
                            }
                            _ => {
                                // P: res, obj, rhs
                                self.operate_property_default(
                                    w1,
                                    w2,
                                    group,
                                    Some(w3),
                                )?;
                                pc += 4;
                            }
                        }
                    }
                }
                82 => {
                    // BNOT
                    let v = self.regs.get(w1)?;
                    let i = legacy_as_integer(&v)?;
                    self.regs.set(w1, Value::Integer(!i))?;
                    pc += 2;
                }
                83 => {
                    // TYPEOF
                    let v = self.regs.get(w1)?;
                    let s = ops::type_of(&v);
                    self.regs.set(w1, Value::string(s))?;
                    pc += 2;
                }
                84 => {
                    // TYPEOFD res, obj, data
                    let obj = self.regs.get(w2)?;
                    let name = ctx_data_str(&ctx_local, w3)?;
                    let caller = self.caller_this();
                    let r = match get_prop_opt_ex(self.vm, &obj, &name, false, caller, true)? {
                        Some(v) => Value::string(ops::type_of(&v)),
                        None => Value::string("undefined"),
                    };
                    if w1 != 0 {
                        self.regs.set(w1, r)?;
                    }
                    pc += 4;
                }
                85 => {
                    // TYPEOFI res, obj, idx
                    let obj = self.regs.get(w2)?;
                    let idx = self.regs.get(w3)?;
                    let caller = self.caller_this();
                    let r = match get_index_opt_ex(self.vm, &obj, &idx, false, caller, true)? {
                        Some(v) => Value::string(ops::type_of(&v)),
                        None => Value::string("undefined"),
                    };
                    if w1 != 0 {
                        self.regs.set(w1, r)?;
                    }
                    pc += 4;
                }
                86 => {
                    // EVAL
                    let reg = w1;
                    let v = self.regs.get(reg)?;
                    let src = legacy_as_string(&v)?;
                    let res = if src.is_empty() {
                        Value::Void
                    } else {
                        self.vm.eval_expression_with_this(&src, self.this_obj)?
                    };
                    self.regs.set(reg, res)?;
                    pc += 2;
                }
                87 => {
                    // EEXP
                    let reg = w1;
                    let v = self.regs.get(reg)?;
                    let src = legacy_as_string(&v)?;
                    if !src.is_empty() {
                        let _ = self.vm.eval_source_with_this(&src, self.this_obj)?;
                    }
                    pc += 2;
                }
                88 => {
                    // CHKINS (name, target)
                    let name_v = self.regs.get(w2)?;
                    let targ = self.regs.get(w1)?;
                    let name = match &name_v {
                        Value::String(s) => Some(s.to_string()),
                        Value::Void => None,
                        other => Some(legacy_as_string(other)?),
                    };
                    let r = match name {
                        Some(n) => self.vm.instanceof_named(&targ, &n),
                        None => false,
                    };
                    self.regs.set(w1, Value::bool(r))?;
                    pc += 3;
                }
                89 => {
                    // ASC
                    let v = self.regs.get(w1)?;
                    let code_point = match &v {
                        Value::Void => 0i64,
                        Value::Octet(_) => return Err(convert_error(&v, "String")),
                        Value::String(s) => s.chars().next().map(|c| c as i64).unwrap_or(0),
                        other => ops::to_string(other)
                            .chars()
                            .next()
                            .map(|c| c as i64)
                            .unwrap_or(0),
                    };
                    self.regs.set(w1, Value::Integer(code_point))?;
                    pc += 2;
                }
                90 => {
                    // CHR
                    let v = self.regs.get(w1)?;
                    let n = legacy_as_integer(&v)? as u32;
                    let s = char::from_u32(n).map(|c| c.to_string()).unwrap_or_default();
                    self.regs.set(w1, Value::string(s))?;
                    pc += 2;
                }
                91 => {
                    // NUM
                    let v = self.regs.get(w1)?;
                    let nv = legacy_to_number(&v)?;
                    self.regs.set(w1, nv)?;
                    pc += 2;
                }
                92 => {
                    // CHS
                    let v = self.regs.get(w1)?;
                    let nv = legacy_changesign(&v)?;
                    self.regs.set(w1, nv)?;
                    pc += 2;
                }
                93 => {
                    // INV
                    let v = self.regs.get(w1)?;
                    let r = match &v {
                        Value::Null => return Err(null_access()),
                        Value::Object(_) => self.vm.invalidate_value(v.clone())?,
                        _ => false,
                    };
                    self.regs.set(w1, Value::bool(r))?;
                    pc += 2;
                }
                94 => {
                    // CHKINV
                    let v = self.regs.get(w1)?;
                    let r = match &v {
                        Value::Null => return Err(null_access()),
                        Value::Object(_) => self.vm.is_valid_value(&v),
                        _ => true,
                    };
                    self.regs.set(w1, Value::bool(r))?;
                    pc += 2;
                }
                95 => {
                    // INT
                    let v = self.regs.get(w1)?;
                    let i = legacy_as_integer(&v)?;
                    self.regs.set(w1, Value::Integer(i))?;
                    pc += 2;
                }
                96 => {
                    // REAL
                    let v = self.regs.get(w1)?;
                    let r = legacy_as_real(&v)?;
                    self.regs.set(w1, Value::Real(r))?;
                    pc += 2;
                }
                97 => {
                    // STR
                    let v = self.regs.get(w1)?;
                    let s = legacy_as_string(&v)?;
                    self.regs.set(w1, Value::string(s))?;
                    pc += 2;
                }
                98 => {
                    // OCTET
                    let v = self.regs.get(w1)?;
                    let nv = match v {
                        Value::Octet(_) => v,
                        Value::Void => Value::Octet(Rc::from(&[][..])),
                        other => return Err(convert_error(&other, "Octet")),
                    };
                    self.regs.set(w1, nv)?;
                    pc += 2;
                }
                99 | 102 => {
                    // CALL / NEW
                    let res_reg = w1;
                    let fn_reg = w2;
                    let callee = self.regs.get(fn_reg)?;
                    // Fast path: direct call to a plain legacy script closure.
                    if op == 99 {
                        if let Value::Object(fid) = &callee {
                            let fid = *fid;
                            if let Some((ctx, bound_this, canonical)) =
                                fast_legacy_closure_info(self.vm, fid)
                            {
                                let call_this = bound_this.or(Some(self.caller_this()));
                                let self_obj = canonical.or(Some(fid));
                                let (args, consumed) =
                                    self.collect_call_args_no_slots(code, pc + 3)?;
                                let r = exec_legacy(self.vm, ctx, call_this, args, 0, self_obj)?;
                                if res_reg != 0 {
                                    self.regs.set(res_reg, r)?;
                                }
                                pc += 3 + consumed;
                                continue;
                            }
                        }
                    }
                    let (args, slots, consumed) = self.collect_call_args(code, pc + 3)?;
                    let caller = self.caller_this();
                    let (r, writes) = if op == 99 {
                        call_function_explicit(self.vm, &callee, args, caller)?
                    } else {
                        match &callee {
                            Value::Object(_) => (self.vm.new_value(callee.clone(), args)?, Vec::new()),
                            Value::Null => return Err(null_access()),
                            other => return Err(convert_error(other, "Object")),
                        }
                    };
                    apply_out_writes_to_slots(&mut self.regs, &slots, writes)?;
                    self.vm.recycle_legacy_slots(slots);
                    if res_reg != 0 {
                        self.regs.set(res_reg, r)?;
                    }
                    pc += 3 + consumed;
                }
                100 | 101 => {
                    // CALLD / CALLI
                    let res_reg = w1;
                    let obj_reg = w2;
                    let name_operand = w3;
                    let receiver_raw = self.regs.get(obj_reg)?;
                    let receiver = match &receiver_raw {
                        Value::Object(id) => match self.vm.self_bound_target(*id) {
                            Some(t) => Value::Object(t),
                            None => receiver_raw,
                        },
                        _ => receiver_raw,
                    };
                    let owned_name: String;
                    let name: &str = if op == 100 {
                        ctx_data_str(&ctx_local, name_operand)?
                    } else {
                        let nv = self.regs.get(name_operand)?;
                        owned_name = legacy_as_string(&nv)?;
                        &owned_name
                    };
                    let explicit_this =
                        closure_bound_this(self.vm, &receiver).unwrap_or(self.caller_this());
                    // Fast path: ordinary object data member holding a plain
                    // legacy script closure. Identifier calls go through the
                    // this-proxy object, so resolve on the caller's this first
                    // (then globals) like the generic proxy FuncCall path.
                    if op == 100
                        && !trace_method_enabled(name)
                        && parse_array_index_name(name).is_none()
                    {
                        if let Value::Object(rid) = &receiver {
                            let rid = *rid;
                            let mut default_this = if self.vm.is_class_object(rid) {
                                explicit_this
                            } else {
                                rid
                            };
                            let mut fid_opt: Option<ObjId> = None;
                            if self.vm.is_legacy_proxy(rid) {
                                let t = explicit_this;
                                let own_only = self.vm.legacy_in_class_init(t);
                                if own_only {
                                    if let Some(h) = self.vm.resolve_own_member(t, name) {
                                        if let PropSlot::Data(Value::Object(fid)) = h.slot {
                                            fid_opt = Some(fid);
                                        }
                                    }
                                } else if let Some(fid) = self.vm.member_closure_probe(t, name) {
                                    fid_opt = Some(fid);
                                } else {
                                    // Full resolution fallback: a non-closure
                                    // member on t still shadows globals.
                                    let hit = match self.vm.resolve_member(t, name).ok().flatten()
                                    {
                                        Some(h) => Some(h),
                                        None if t != self.vm.globals => self
                                            .vm
                                            .resolve_member(self.vm.globals, name)
                                            .ok()
                                            .flatten(),
                                        None => None,
                                    };
                                    if let Some(h) = hit {
                                        if let PropSlot::Data(Value::Object(fid)) = h.slot {
                                            fid_opt = Some(fid);
                                        }
                                    }
                                }
                                default_this = explicit_this;
                            } else if self
                                .vm
                                .arena
                                .get(rid)
                                .map(|o| !o.invalidated)
                                .unwrap_or(false)
                            {
                                fid_opt = match self.vm.member_closure_probe(rid, name) {
                                    Some(fid) => Some(fid),
                                    None => self
                                        .vm
                                        .resolve_member(rid, name)
                                        .ok()
                                        .flatten()
                                        .and_then(|h| match h.slot {
                                            PropSlot::Data(Value::Object(fid)) => Some(fid),
                                            _ => None,
                                        }),
                                };
                            }
                            if let Some(fid) = fid_opt {
                                if let Some((ctx, bound_this, canonical)) =
                                    fast_legacy_closure_info(self.vm, fid)
                                {
                                    let call_this = bound_this.or(Some(default_this));
                                    let self_obj = canonical.or(Some(fid));
                                    let (args, consumed) =
                                        self.collect_call_args_no_slots(code, pc + 4)?;
                                    let r = exec_legacy(
                                        self.vm,
                                        ctx,
                                        call_this,
                                        args,
                                        0,
                                        self_obj,
                                    )?;
                                    if res_reg != 0 {
                                        self.regs.set(res_reg, r)?;
                                    }
                                    pc += 4 + consumed;
                                    continue;
                                }
                            }
                        }
                    }
                    let (args, slots, consumed) = self.collect_call_args(code, pc + 4)?;
                    let (r, writes) = match call_member_explicit(
                        self.vm,
                        &receiver,
                        &name,
                        args,
                        explicit_this,
                        None,
                    ) {
                        Ok(v) => v,
                        Err(e) if e.message().contains("does not exist") => {
                            // Free identifiers inside functions created in a
                            // legacy context (e.g. eval'd property getters)
                            // resolve through the defining context chain of
                            // this closure: retry on the `this` recorded for
                            // the parent context. `args` was moved into the
                            // failed call above; rebuild it only on this cold
                            // error path.
                            let (args, _, _) = self.collect_call_args(code, pc + 4)?;
                            let mut found: Option<(Value, Vec<(usize, Value)>)> = None;
                            let mut p = ctx_local.parent;
                            let mut depth = 0usize;
                            while let Some(pid) = p {
                                depth += 1;
                                if depth > 32 {
                                    break;
                                }
                                let Some(pctx) = legacy_ctx_rc(self.vm, pid) else {
                                    break;
                                };
                                let key = Rc::as_ptr(&pctx) as usize;
                                if let Some(&t) = self.vm.legacy_ctx_this.get(&key) {
                                    if let Ok(v) = call_member_explicit(
                                        self.vm,
                                        &Value::Object(t),
                                        &name,
                                        args.clone(),
                                        t,
                                        None,
                                    ) {
                                        found = Some(v);
                                        break;
                                    }
                                }
                                p = pctx.parent;
                            }
                            match found {
                                Some(v) => v,
                                None => return Err(e),
                            }
                        }
                        Err(e) => return Err(e),
                    };
                    apply_out_writes_to_slots(&mut self.regs, &slots, writes)?;
                    if res_reg != 0 {
                        self.regs.set(res_reg, r)?;
                    }
                    pc += 4 + consumed;
                }
                103 | 110 => {
                    // GPD / GPDS
                    let res = w1;
                    let obj = self.regs.get(w2)?;
                    let name = ctx_data_str(&ctx_local, w3)?;
                    if let Value::Object(id) = &obj {
                        let id = *id;
                        if !self.vm.is_legacy_proxy(id) {
                            if let Some(o) = self.vm.arena.get(id) {
                                if !o.invalidated {
                                    if let Some(PropSlot::Data(v)) = o.props.get(name) {
                                        if !matches!(v, Value::Object(_)) {
                                            let v = v.clone();
                                            self.regs.set(res, v)?;
                                            pc += 4;
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let caller = self.caller_this();
                    let v = get_prop_required(
                        self.vm,
                        &obj,
                        &name,
                        op == 110,
                        caller,
                    )?;
                    self.regs.set(res, v)?;
                    pc += 4;
                }
                104 | 105 | 106 | 111 => {
                    // SPD, SPDE, SPDEH, SPDS
                    let obj_raw = self.regs.get(w1)?;
                    let obj = match &obj_raw {
                        Value::Object(id) => match self.vm.self_bound_target(*id) {
                            Some(t) => Value::Object(t),
                            None => obj_raw,
                        },
                        _ => obj_raw,
                    };
                    let name = ctx_data_str(&ctx_local, w2)?;
                    let val = self.regs.get(w3)?;
                    let caller = self.caller_this();
                    let val = self.vm.self_bind_value(val, caller);

                    let ensure = op != 104;
                    let ignoreprop = op == 111;
                    if !ignoreprop {
                        if let Value::Object(id) = &obj {
                            let id = *id;
                            if !self.vm.is_legacy_proxy(id)
                                && !self.vm.is_prop_sticky(id, name)
                                && (self.vm.call_missing.is_empty()
                                    || !self.vm.call_missing.contains(&id))
                            {
                                if let Some(o) = self.vm.arena.get_mut(id) {
                                    if !o.invalidated {
                                        if let Some(slot) = o.props.get_mut(name) {
                                            match slot {
                                                PropSlot::Data(v)
                                                    if !matches!(v, Value::Object(_)) =>
                                                {
                                                    *v = val;
                                                    pc += 4;
                                                    continue;
                                                }
                                                PropSlot::NativeMethod(_)
                                                | PropSlot::NativeCtor(_) => {
                                                    *slot = PropSlot::Data(val);
                                                    pc += 4;
                                                    continue;
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let caller = self.caller_this();
                    set_prop_required(
                        self.vm,
                        &obj,
                        &name,
                        val,
                        ensure,
                        ignoreprop,
                        caller,
                    )?;
                    pc += 4;
                }
                107 | 112 => {
                    // GPI / GPIS
                    let res = w1;
                    let obj = self.regs.get(w2)?;
                    let idx = self.regs.get(w3)?;
                    let caller = self.caller_this();
                    let v = get_index_required(
                        self.vm,
                        &obj,
                        &idx,
                        op == 112,
                        caller,
                    )?;
                    self.regs.set(res, v)?;
                    pc += 4;
                }
                108 | 109 | 113 => {
                    // SPI, SPIE, SPIS
                    let obj = self.regs.get(w1)?;
                    let idx = self.regs.get(w2)?;
                    let val = self.regs.get(w3)?;
                    let caller = self.caller_this();
                    let val = self.vm.self_bind_value(val, caller);

                    let ensure = op != 108;
                    let ignoreprop = op == 113;
                    let caller = self.caller_this();
                    set_index_required(
                        self.vm,
                        &obj,
                        &idx,
                        val,
                        ensure,
                        ignoreprop,
                        caller,
                    )?;
                    pc += 4;
                }
                114 => {
                    // SETP
                    let target = self.regs.get(w1)?;
                    let val = self.regs.get(w2)?;
                    let caller = self.caller_this();
                    default_prop_set(self.vm, &target, caller, val)?;
                    pc += 3;
                }
                115 => {
                    // GETP
                    let target = self.regs.get(w2)?;
                    let caller = self.caller_this();
                    let v = default_prop_get(self.vm, &target, caller)?;
                    self.regs.set(w1, v)?;
                    pc += 3;
                }
                116 => {
                    // DELD
                    let res = w1;
                    let obj = self.regs.get(w2)?;
                    let name = ctx_data_str(&ctx_local, w3)?;
                    let caller = self.caller_this();
                    let r = match delete_member(self.vm, &obj, &name, caller) {
                        Ok(b) => b,
                        Err(e) if e.message().contains("does not exist") => false,
                        Err(e) => return Err(e),
                    };
                    if res != 0 {
                        self.regs.set(res, Value::bool(r))?;
                    }
                    pc += 4;
                }
                117 => {
                    // DELI
                    let res = w1;
                    let obj = self.regs.get(w2)?;
                    let idx = self.regs.get(w3)?;
                    let caller = self.caller_this();
                    let r = delete_index_exact(self.vm, &obj, &idx, caller)?;
                    if res != 0 {
                        self.regs.set(res, Value::bool(r))?;
                    }
                    pc += 4;
                }
                118 => {
                    // SRV
                    let v = self.regs.get(w1)?;
                    self.result = Some(v);
                    pc += 2;
                }
                119 => {
                    // RET
                    return Ok(LegacyOutcome::Return(
                        self.result.take().unwrap_or(Value::Void),
                    ));
                }
                120 => {
                    // ENTRY catch_off, exreg
                    let catch_off = w1;
                    let exreg = w2;
                    let catch_pc = (pc as isize + catch_off as isize) as usize;
                    if self.try_depth >= 64 {
                        return Err(TjsThrow::error(format!(
                            "legacy VM try nesting exceeded in {} at pc {}",
                            self.ctx.name, pc
                        )));
                    }
                    self.try_depth += 1;
                    let nested = self.run(pc + 3);
                    self.try_depth -= 1;
                    match nested {
                        Ok(LegacyOutcome::Next(next)) => {
                            pc = next;
                        }
                        Ok(LegacyOutcome::Return(v)) => {
                            return Ok(LegacyOutcome::Return(v));
                        }
                        Err(err) => {
                            let caught = context_exception_object(self.vm, err);
                            self.regs.set(exreg, caught)?;
                            pc = catch_pc;
                        }
                    }
                }
                121 => {
                    // EXTRY
                    return Ok(LegacyOutcome::Next(pc + 1));
                }
                122 => {
                    // THROW
                    let v = self.regs.get(w1)?;
                    return Err(TjsThrow::from_value(v));
                }
                123 => {
                    // CHGTHIS dst, src
                    let dst = w1;
                    let src = w2;
                    let callee = self.regs.get(dst)?;
                    let ctxv = self.regs.get(src)?;
                    let new_ctx = match &ctxv {
                        Value::Object(id) => Some(*id),
                        Value::Null => None,
                        other => return Err(convert_error(other, "Object")),
                    };
                    let bound = bind_closure_this(self.vm, callee, new_ctx);
                    self.regs.set(dst, bound)?;
                    pc += 3;
                }
                124 => {
                    // GLOBAL
                    let g = Value::Object(self.vm.globals);
                    self.regs.set(w1, g)?;
                    pc += 2;
                }
                125 => {
                    // ADDCI: add class instance info to object in reg1
                    let target = self.regs.get(w1)?;
                    let name_v = self.regs.get(w2)?;
                    if let Value::Object(id) = target {
                        let name = match &name_v {
                            Value::String(s) => s.to_string(),
                            other => legacy_as_string(other)?,
                        };
                        if let Some(o) = self.vm.arena.get_mut(id) {
                            o.class_names.push(name);
                        }
                    }
                    pc += 3;
                }
                126 => {
                    // REGMEMBER: copy members of this class context to this
                    let Some(dest) = self.this_obj else {
                        return Err(null_access());
                    };
                    // Find the context object currently executing; self_obj is
                    // passed by call sites invoking class contexts.
                    let class_id = self.self_obj.ok_or_else(|| {
                        TjsThrow::error("internal error: REGMEMBER without class context object")
                    })?;
                    let host = canonical_of(self.vm, class_id).unwrap_or(class_id);
                    let members: Vec<(String, Value)> = self
                        .vm
                        .arena
                        .get(host)
                        .map(|o| {
                            o.props
                                .iter()
                                .filter_map(|(k, slot)| match slot {
                                    PropSlot::Data(v) => Some((k.clone(), v.clone())),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    for (name, v) in members {
                        let bound = match v {
                            Value::Object(id) => {
                                // Stack-compiled closures (e.g. objectHookInjection
                                // wrappers) must bind `this` to the instance too.
                                let is_closure = matches!(
                                    self.vm.arena.get(id).map(|o| &o.data),
                                    Some(ObjectData::Closure(_))
                                );
                                if is_closure || closure_bound_this(self.vm, &v).is_some() {
                                    bind_closure_this(self.vm, v, Some(dest))
                                } else {
                                    v
                                }
                            }
                            other => other,
                        };
                        let exists = self
                            .vm
                            .arena
                            .get(dest)
                            .map(|o| o.props.contains_key(&name))
                            .unwrap_or(false);
                        if !exists && self.vm.call_missing.contains(&dest) {
                            if self.vm.missing_set(dest, &name, bound.clone())? {
                                continue;
                            }
                        }
                        if let Some(o) = self.vm.arena.get_mut(dest) {
                            o.props.insert(name, PropSlot::Data(bound));
                        }
                    }
                    pc += 1;
                }
                127 => {
                    // DEBUGGER
                    pc += 1;
                }
                other => {
                    return Err(TjsThrow::error(format!(
                        "invalid legacy VM opcode {}",
                        other
                    )));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum MemberKey<'a> {
    Name(&'a str),
    Default,
}

/// Parser used by tTJSArrayObject for member names that address an element
/// (`IsNumber` in reference `tjsArray.cpp`): optional surrounding whitespace,
/// optional sign, digits with optional `.` characters, then `TJS_atoi`.
fn parse_array_index_name(name: &str) -> Option<i64> {
    let s = name.trim();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut neg = false;
    if bytes[i] == b'-' {
        neg = true;
        i += 1;
    } else if bytes[i] == b'+' {
        i += 1;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || !bytes[i].is_ascii_digit() {
        return None;
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        i += 1;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i != bytes.len() {
        return None;
    }
    // TJS_atoi: sign + leading integer part (stops at '.').
    let mut j = 0usize;
    let mut n: i64 = 0;
    if bytes[j] == b'-' || bytes[j] == b'+' {
        j += 1;
    }
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((bytes[j] - b'0') as i64);
        j += 1;
    }
    Some(if neg || bytes[0] == b'-' { -n } else { n })
}

fn bind_closure_this(vm: &mut Vm, callee: Value, context: Option<ObjId>) -> Value {
    let Value::Object(id) = callee else {
        return callee;
    };
    if vm.is_property_object(id) {
        return vm.bind_property_this(id, context);
    }
    match vm.arena.get(id).map(|o| &o.data) {
        Some(ObjectData::Closure(fo)) => {
            if context.is_none() && fo.this_obj.is_none() {
                return Value::Object(id);
            }
            let mut nfo = fo.clone();
            match &nfo.code {
                FunctionCode::Reg(_) => {
                    nfo.this_obj = context;
                }
                FunctionCode::Legacy(_) => {
                    if nfo.canonical.is_none() {
                        nfo.canonical = Some(id);
                    }
                    nfo.this_obj = context;
                }
            }
            let nid = vm.alloc_obj(ScriptObject::closure(nfo));
            Value::Object(nid)
        }
        Some(ObjectData::Class(cd)) => {
            if context.is_none() && cd.this_obj.is_none() {
                return Value::Object(id);
            }
            let mut ncd = cd.clone();
            if ncd.canonical.is_none() {
                ncd.canonical = Some(id);
            }
            ncd.this_obj = context;
            let nid = vm.alloc_obj(ScriptObject::class(*ncd));
            Value::Object(nid)
        }
        Some(ObjectData::NativeFunction { func, this_obj }) => {
            if context.is_none() && this_obj.is_none() {
                return Value::Object(id);
            }
            let nid = vm.alloc_obj(ScriptObject::native_function(*func, context));
            Value::Object(nid)
        }
        _ => Value::Object(id),
    }
}

fn delete_index_exact(
    vm: &mut Vm,
    target: &Value,
    idx: &Value,
    caller_this: ObjId,
) -> Result<bool, TjsThrow> {
    match target {
        Value::Object(id) => {
            let id = *id;
            if vm.is_legacy_proxy(id) {
                if delete_index_on(vm, caller_this, idx)? {
                    return Ok(true);
                }
                let g = vm.globals;
                if caller_this != g {
                    return delete_index_on(vm, g, idx);
                }
                return Ok(false);
            }
            delete_index_on(vm, id, idx)
        }
        Value::Null => Err(null_access()),
        other => Err(convert_error(other, "Object")),
    }
}

fn delete_index_on(vm: &mut Vm, id: ObjId, idx: &Value) -> Result<bool, TjsThrow> {
    if let Some(f) = vm.find_class_ops(id, |o| o.delete_index) {
        return f(vm, id, idx);
    }
    let key = match idx {
        Value::String(s) => s.to_string(),
        other => ops::to_string(other),
    };
    delete_member_on(vm, id, &key)
}

fn convert_reg_error(err: TjsThrow, ctx: &LegacyContext) -> TjsThrow {
    let name = if ctx.name.is_empty() {
        format!("({})", ctx.source_name)
    } else {
        format!("{} ({})", ctx.name, ctx.source_name)
    };
    err.with_frame(&name)
}

/// Execute a legacy context starting at `start_ip`.
pub(crate) fn exec_legacy(
    vm: &mut Vm,
    ctx: Rc<LegacyContext>,
    this_obj: Option<ObjId>,
    args: Vec<Value>,
    start_ip: usize,
    self_obj: Option<ObjId>,
) -> Result<Value, TjsThrow> {
    vm.legacy_ctx_stack.push(ctx.clone());
    let r = exec_legacy_inner(vm, ctx, this_obj, args, start_ip, self_obj);
    vm.legacy_ctx_stack.pop();
    r
}

fn exec_legacy_inner(
    vm: &mut Vm,
    ctx: Rc<LegacyContext>,
    this_obj: Option<ObjId>,
    mut args: Vec<Value>,
    start_ip: usize,
    self_obj: Option<ObjId>,
) -> Result<Value, TjsThrow> {
    if vm.trace_stack.len() >= 256 {
        return Err(TjsThrow::error(format!(
            "legacy VM call depth exceeded in {} ({})",
            ctx.name, ctx.source_name
        )));
    }
    if let Some(to) = this_obj {
        vm.legacy_ctx_this.insert(Rc::as_ptr(&ctx) as usize, to);
    }
    let base_i = ctx.max_variable_count
        .max(0)
        .saturating_add(ctx.variable_reserve_count.max(0));
    let base = base_i as usize;
    let total = base
        .saturating_add(1)
        .saturating_add(ctx.max_frame_count.max(0) as usize);
    let mut regs = vm.legacy_reg_pool.pop().unwrap_or_default();
    if regs.len() > total {
        regs.truncate(total);
    } else if regs.len() < total {
        if regs.capacity() < total {
            regs.reserve(total);
        }
        regs.resize(total, Value::Void);
    }
    // Reset the pooled frame in one pass (drop old values and write Void).
    for r in regs.iter_mut() {
        *r = Value::Void;
    }
    let mut state = LegacyRunState { regs, base };

    // Reference register layout: ra[-1] = objthis, ra[-2] = this-proxy.
    let len0 = state.regs.len();
    let v_this = this_obj.map(Value::Object).unwrap_or(Value::Null);
    if base >= 1 && base - 1 < len0 {
        state.regs[base - 1] = v_this;
    } else {
        state.set(-1, v_this)?;
    }
    let proxy = vm.legacy_proxy();
    if base >= 2 && base - 2 < state.regs.len() {
        state.regs[base - 2] = Value::Object(proxy);
    } else {
        state.set(-2, Value::Object(proxy))?;
    }
    let this_id = this_obj.unwrap_or(vm.globals);
    let trace_func = {
        use std::sync::OnceLock;
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if !*ENABLED.get_or_init(|| {
            std::env::var("KRKR_RS_TRACE_TJSFUNC")
                .map(|p| !p.is_empty())
                .unwrap_or(false)
        }) {
            false
        } else {
            static FUNCS: OnceLock<Vec<String>> = OnceLock::new();
            FUNCS
                .get_or_init(|| {
                    std::env::var("KRKR_RS_TRACE_TJSFUNC")
                        .ok()
                        .map(|p| {
                            p.split(',')
                                .filter(|x| !x.is_empty())
                                .map(|x| x.to_string())
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .iter()
                .any(|x| x == &ctx.name)
        }
    };
    let trace_args = if trace_func { args.clone() } else { Vec::new() };
    let arg_count = ctx.arg_count.max(0);
    let base_i = base as isize;
    if ctx.uses_full_args {
        for i in 0..arg_count {
            let v = args.get(i as usize).cloned().unwrap_or(Value::Void);
            let slot = base_i - 3 - i as isize;
            if slot >= 0 && (slot as usize) < state.regs.len() {
                state.regs[slot as usize] = v;
            } else {
                state.set(-3 - i, v)?;
            }
        }
    } else {
        // Move arguments into the callee register window instead of cloning
        // them (the argument list is not observable when the function has no
        // ... / * rest usage).
        for i in 0..arg_count {
            let v = if (i as usize) < args.len() {
                std::mem::replace(&mut args[i as usize], Value::Void)
            } else {
                Value::Void
            };
            let slot = base_i - 3 - i as isize;
            if slot >= 0 && (slot as usize) < state.regs.len() {
                state.regs[slot as usize] = v;
            } else {
                state.set(-3 - i, v)?;
            }
        }
    }
    if ctx.collapse_base >= 0 {
        let cb = ctx.collapse_base;
        let tail: Vec<Value> = if (cb as usize) < args.len() {
            args[cb as usize..].to_vec()
        } else {
            Vec::new()
        };
        let arr = crate::array::new_array_object(vm, tail);
        state.set(-3 - cb, Value::Object(arr))?;
    }
    if trace_func {
        eprintln!(
            "[tjsfunc-enter] {} ({}:{}) this={:?} args={:?}",
            ctx.name, ctx.source_name, start_ip, this_obj, trace_args
        );
    }
    let mut run = LegacyRun {
        vm,
        ctx: ctx.clone(),
        regs: state,
        this_obj,
        this_id,
        args,
        flag: false,
        result: None,
        self_obj,
        try_depth: 0,
    };
    run.vm.current_this.push(this_id);
    run.vm.trace_stack.push(crate::vm::TraceFrame::Legacy(ctx.clone()));
    let track_class_init = ctx.context_type == LegacyContextType::Class;
    if track_class_init {
        if let Some(inst) = this_obj {
            run.vm.legacy_class_init_insts.push(inst);
        }
    }
    let outcome = run.run(start_ip);
    if track_class_init {
        if this_obj.is_some() {
            run.vm.legacy_class_init_insts.pop();
        }
    }
    run.vm.trace_stack.pop();
    run.vm.current_this.pop();
    if trace_func {
        let rv: Option<&Value> = match &outcome {
            Ok(LegacyOutcome::Return(v)) => Some(v),
            Ok(LegacyOutcome::Next(_)) => None,
            Err(e) => {
                eprintln!("[tjsfunc-err] {} ({}): {}", ctx.name, ctx.source_name, e.message());
                None
            }
        };
        if let Some(v) = rv {
            eprintln!("[tjsfunc-exit] {} -> {:?}", ctx.name, v);
        }
    }
    let result = match outcome {
        Ok(LegacyOutcome::Return(v)) => Ok(v),
        Ok(LegacyOutcome::Next(_)) => Ok(run.result.take().unwrap_or(Value::Void)),
        Err(e) => Err(convert_reg_error(e, &ctx)),
    };
    let back = std::mem::take(&mut run.regs.regs);
    if back.capacity() <= 4096 && run.vm.legacy_reg_pool.len() < 32 {
        run.vm.legacy_reg_pool.push(back);
    }
    let mut call_args = std::mem::take(&mut run.args);
    call_args.clear();
    if call_args.capacity() <= 64 && run.vm.arg_pool.len() < 64 {
        run.vm.arg_pool.push(call_args);
    }
    result
}

#[cfg(test)]
mod tmp_disasm {
    use super::*;

    fn instr_len(code: &[i32], pc: usize) -> usize {
        let op = code[pc];
        match op {
            0 | 14 | 119 | 121 | 126 | 127 => 1,
            1 | 2 | 4 | 7 | 8 | 9 | 10 | 88 | 114 | 115 | 120 | 123 | 125 => 3,
            3 | 5 | 6 | 11 | 12 | 13 | 15 | 16 | 17 | 82 | 83 | 86 | 87 | 89 | 90 | 91
            | 92 | 93 | 94 | 95 | 96 | 97 | 98 | 118 | 122 | 124 => 2,
            18..=81 => {
                let rel = op - 18;
                let group = rel / 4;
                let variant = rel % 4;
                if group <= 1 {
                    match variant {
                        0 => 2,
                        1 | 2 => 4,
                        _ => 3,
                    }
                } else {
                    match variant {
                        0 => 3,
                        1 | 2 => 5,
                        _ => 4,
                    }
                }
            }
            84 | 85 | 103 | 104 | 105 | 106 | 107 | 108 | 109 | 110 | 111 | 112 | 113 | 116
            | 117 => 4,
            99 | 102 => {
                let argc = code[pc + 3];
                let consumed = if argc >= 0 {
                    argc as usize + 1
                } else if argc == -1 {
                    1
                } else if argc == -2 {
                    let fat = code.get(pc + 4).copied().unwrap_or(0).max(0) as usize;
                    fat * 2 + 2
                } else {
                    1
                };
                3 + consumed
            }
            100 | 101 => {
                let argc = code[pc + 4];
                let consumed = if argc >= 0 {
                    argc as usize + 1
                } else if argc == -1 {
                    1
                } else if argc == -2 {
                    let fat = code.get(pc + 5).copied().unwrap_or(0).max(0) as usize;
                    fat * 2 + 2
                } else {
                    1
                };
                4 + consumed
            }
            _ => 1,
        }
    }

    fn fmt_data(data: &DataArea, spec: &[(i32, i32)], idx: i32) -> String {
        if idx < 0 || idx as usize >= spec.len() {
            return format!("#{}", idx);
        }
        let (ty, i) = spec[idx as usize];
        match ty {
            0 => "void".to_string(),
            1 => "null".to_string(),
            2 | 10 => format!("obj#{}", i),
            3 => format!("{:?}", string_at(data, i).unwrap_or_default()),
            4 => format!("octet#{}", i),
            5 => format!("real:{}", data.doubles.get(i as usize).copied().unwrap_or(0.0)),
            6 => format!("int:{}", data.bytes.get(i as usize).copied().unwrap_or(0)),
            7 => format!("int:{}", data.shorts.get(i as usize).copied().unwrap_or(0)),
            8 => format!("int:{}", data.longs.get(i as usize).copied().unwrap_or(0)),
            9 => format!("int:{}", data.longlongs.get(i as usize).copied().unwrap_or(0)),
            _ => format!("?ty{}:{}", ty, i),
        }
    }

    #[test]
    fn tmp_dump_bc() {
        let Ok(path) = std::env::var("KRKR_RS_DISASM_FILE") else {
            return;
        };
        let filter = std::env::var("KRKR_RS_DISASM_FILTER").unwrap_or_default();
        let bytes = std::fs::read(&path).unwrap();
        let mut r = Reader::new(&bytes);
        let _tag = r.i32().unwrap();
        let _ver = r.i32().unwrap();
        let _filesize = r.i32().unwrap();
        let _data_tag = r.i32().unwrap();
        let data_size = r.i32().unwrap();
        let data = read_data_area(&mut r).unwrap();
        let after_data = 12usize + data_size as usize;
        let mut ro = Reader::new(&bytes);
        ro.pos = after_data;
        let _obj_tag = ro.i32().unwrap();
        let _objsize = ro.i32().unwrap();
        let (descs, toplevel) = read_objects(&mut ro, &data).unwrap();
        println!("toplevel={} contexts={}", toplevel, descs.len());
        for (i, d) in descs.iter().enumerate() {
            let name = if d.name >= 0 {
                string_at(&data, d.name).unwrap_or_default()
            } else {
                String::new()
            };
            if !filter.is_empty() && !name.contains(&filter) && d.context_type != 6 {
                continue;
            }
            println!(
                "#{} parent={} name={:?} ctype={} argc={} maxvar={} reserve={} code={} scptr={:?} scget={}",
                i,
                d.parent,
                name,
                d.context_type,
                d.arg_count,
                d.max_variable_count,
                d.variable_reserve_count,
                d.code.len(),
                d.sc_getter_ptrs,
                d.super_class_getter
            );
            let code = &d.code;
            let mut pc = 0usize;
            let mut shown = 0usize;
            while pc < code.len() && shown < 20000 {
                let op = code[pc];
                let len = instr_len(code, pc);
                print!("  {:4}: op={:3} [", pc, op);
                for k in 0..len {
                    if k > 0 {
                        print!(",");
                    }
                    if let Some(v) = code.get(pc + k) {
                        print!("{}", v);
                    }
                }
                print!("]");
                match op {
                    1 => print!(" const {}", fmt_data(&data, &d.data_spec, code[pc + 2])),
                    84 => print!(" typeofd {}", fmt_data(&data, &d.data_spec, code[pc + 3])),
                    100 | 101 | 102 => print!(" calld {}", fmt_data(&data, &d.data_spec, code[pc + 3])),
                    103 | 110 => print!(" gpd {}", fmt_data(&data, &d.data_spec, code[pc + 3])),
                    104 | 105 | 106 | 111 => {
                        print!(" spd {}", fmt_data(&data, &d.data_spec, code[pc + 2]))
                    }
                    116 => print!(" deld {}", fmt_data(&data, &d.data_spec, code[pc + 3])),
                    _ => {}
                }
                println!();
                shown += 1;
                pc += len.max(1);
            }
        }
    }
}
