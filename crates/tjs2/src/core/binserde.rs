//! Binary structured storage serializer/deserializer, ported from the
//! reference `tjsBinarySerializer.cpp` (`KBAD100\0` header, MessagePack-like
//! little-endian encoding with UTF-16 strings).


use crate::array::{new_array_object, ArrayState};
use crate::dictionary::{new_dictionary_object, DictionaryState};
use crate::error::TjsThrow;
use crate::object::PropSlot;
use crate::value::Value;
use crate::vm::Vm;
use crate::ObjId;

pub(crate) const HEADER: [u8; 8] = *b"KBAD100\0";

const TYPE_NIL: u8 = 0xC0;
const TYPE_VOID: u8 = 0xC1;
const TYPE_TRUE: u8 = 0xC2;
const TYPE_FALSE: u8 = 0xC3;
const TYPE_STRING8: u8 = 0xC4;
const TYPE_STRING16: u8 = 0xC5;
const TYPE_STRING32: u8 = 0xC6;
const TYPE_FLOAT: u8 = 0xCA;
const TYPE_DOUBLE: u8 = 0xCB;
const TYPE_UINT8: u8 = 0xCC;
const TYPE_UINT16: u8 = 0xCD;
const TYPE_UINT32: u8 = 0xCE;
const TYPE_UINT64: u8 = 0xCF;
const TYPE_INT8: u8 = 0xD0;
const TYPE_INT16: u8 = 0xD1;
const TYPE_INT32: u8 = 0xD2;
const TYPE_INT64: u8 = 0xD3;
const TYPE_FIX_RAW_MIN: u8 = 0xD4;
const TYPE_FIX_RAW_MAX: u8 = 0xD9;
const TYPE_RAW16: u8 = 0xDA;
const TYPE_RAW32: u8 = 0xDB;
const TYPE_ARRAY16: u8 = 0xDC;
const TYPE_ARRAY32: u8 = 0xDD;
const TYPE_MAP16: u8 = 0xDE;
const TYPE_MAP32: u8 = 0xDF;

const TYPE_FIX_STRING_MIN: u8 = 0xA0;
const TYPE_FIX_STRING_MAX: u8 = 0xBF;
const TYPE_FIX_ARRAY_MIN: u8 = 0x90;
const TYPE_FIX_ARRAY_MAX: u8 = 0x9F;
const TYPE_FIX_MAP_MIN: u8 = 0x80;
const TYPE_FIX_MAP_MAX: u8 = 0x8F;

fn put_integer(out: &mut Vec<u8>, b: i64) {
    if b < 0 {
        // The reference serializer's negative-fix range check compares a
        // negative `b` against the positive enum constant 0xE0, so it never
        // emits the 0xE0..0xFF negative-fix form; mirror that byte layout.
        if b >= i8::MIN as i64 {
            out.push(TYPE_INT8);
            out.push(b as i8 as u8);
        } else if b >= i16::MIN as i64 {
            out.push(TYPE_INT16);
            out.extend_from_slice(&(b as i16).to_le_bytes());
        } else if b >= i32::MIN as i64 {
            out.push(TYPE_INT32);
            out.extend_from_slice(&(b as i32).to_le_bytes());
        } else {
            out.push(TYPE_INT64);
            out.extend_from_slice(&b.to_le_bytes());
        }
    } else if b <= 0x7F {
        out.push(b as u8);
    } else if b <= 0xFF {
        out.push(TYPE_UINT8);
        out.push(b as u8);
    } else if b <= 0xFFFF {
        out.push(TYPE_UINT16);
        out.extend_from_slice(&(b as u16).to_le_bytes());
    } else if b <= 0xFFFF_FFFF {
        out.push(TYPE_UINT32);
        out.extend_from_slice(&(b as u32).to_le_bytes());
    } else {
        out.push(TYPE_UINT64);
        out.extend_from_slice(&(b as u64).to_le_bytes());
    }
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len();
    if len == 0 {
        out.push(TYPE_FIX_STRING_MIN);
        return;
    }
    if len <= 0x1F {
        out.push(TYPE_FIX_STRING_MIN + len as u8);
    } else if len <= 0xFF {
        out.push(TYPE_STRING8);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(TYPE_STRING16);
        out.extend_from_slice(&(len as u16).to_le_bytes());
    } else if len <= 0xFFFF_FFFF {
        out.push(TYPE_STRING32);
        out.extend_from_slice(&(len as u32).to_le_bytes());
    } else {
        // Unreachable for in-memory strings, keep a defined marker anyway.
        out.push(TYPE_STRING32);
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        return;
    }
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
}

fn put_double(out: &mut Vec<u8>, r: f64) {
    out.push(TYPE_DOUBLE);
    out.extend_from_slice(&r.to_bits().to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, data: &[u8]) {
    let len = data.len();
    if len <= (TYPE_FIX_RAW_MAX - TYPE_FIX_RAW_MIN) as usize {
        out.push(TYPE_FIX_RAW_MIN + len as u8);
    } else if len <= 0xFFFF {
        out.push(TYPE_RAW16);
        out.extend_from_slice(&(len as u16).to_le_bytes());
    } else {
        out.push(TYPE_RAW32);
        out.extend_from_slice(&(len as u32).to_le_bytes());
    }
    out.extend_from_slice(data);
}

fn put_start_map(out: &mut Vec<u8>, count: usize) {
    if count <= (TYPE_FIX_MAP_MAX - TYPE_FIX_MAP_MIN) as usize {
        out.push(TYPE_FIX_MAP_MIN + count as u8);
    } else if count <= 0xFFFF {
        out.push(TYPE_MAP16);
        out.extend_from_slice(&(count as u16).to_le_bytes());
    } else {
        out.push(TYPE_MAP32);
        out.extend_from_slice(&(count as u32).to_le_bytes());
    }
}

fn put_start_array(out: &mut Vec<u8>, count: usize) {
    if count <= (TYPE_FIX_ARRAY_MAX - TYPE_FIX_ARRAY_MIN) as usize {
        out.push(TYPE_FIX_ARRAY_MIN + count as u8);
    } else if count <= 0xFFFF {
        out.push(TYPE_ARRAY16);
        out.extend_from_slice(&(count as u16).to_le_bytes());
    } else {
        out.push(TYPE_ARRAY32);
        out.extend_from_slice(&(count as u32).to_le_bytes());
    }
}

fn dictionary_entries(vm: &Vm, id: ObjId) -> Vec<(String, Value)> {
    let mut entries: Vec<(String, Value)> = match vm.arena.get(id) {
        Some(o) => o
            .props
            .iter()
            .filter_map(|(k, slot)| match slot {
                PropSlot::Data(v) => Some((k.clone(), v.clone())),
                _ => None,
            })
            .collect(),
        None => Vec::new(),
    };
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

struct Writer<'a> {
    vm: &'a Vm,
    out: Vec<u8>,
    stack: Vec<ObjId>,
}

impl<'a> Writer<'a> {
    fn write_value(&mut self, v: &Value) {
        match v {
            Value::Void => self.out.push(TYPE_VOID),
            Value::Null => self.out.push(TYPE_NIL),
            Value::Integer(i) => put_integer(&mut self.out, *i),
            Value::Real(r) => put_double(&mut self.out, *r),
            Value::String(s) => put_string(&mut self.out, s),
            Value::Octet(b) => put_bytes(&mut self.out, b),
            Value::Object(id) => self.write_object(*id),
        }
    }

    fn write_object(&mut self, id: ObjId) {
        if self.stack.contains(&id) {
            self.out.push(TYPE_NIL);
            return;
        }
        if let Ok(arr) = self.vm.native_state::<ArrayState>(id) {
            let items = arr.items.clone();
            self.stack.push(id);
            put_start_array(&mut self.out, items.len());
            for item in &items {
                self.write_value(item);
            }
            self.stack.pop();
        } else if self.vm.native_state::<DictionaryState>(id).is_ok() {
            let entries = dictionary_entries(self.vm, id);
            self.stack.push(id);
            put_start_map(&mut self.out, entries.len());
            for (k, v) in &entries {
                put_string(&mut self.out, k);
                self.write_value(v);
            }
            self.stack.pop();
        } else {
            self.out.push(TYPE_NIL);
        }
    }

    fn write_map_root(&mut self, id: ObjId) {
        let entries = dictionary_entries(self.vm, id);
        put_start_map(&mut self.out, entries.len());
        for (k, v) in &entries {
            put_string(&mut self.out, k);
            self.write_value(v);
        }
    }

    fn write_array_root(&mut self, id: ObjId) {
        let items = match self.vm.native_state::<ArrayState>(id) {
            Ok(arr) => arr.items.clone(),
            Err(_) => Vec::new(),
        };
        put_start_array(&mut self.out, items.len());
        for item in &items {
            self.write_value(item);
        }
    }
}

/// Serialize a root dictionary/array (or an arbitrary object treated as a
/// dictionary, matching the text structured writer) including the header.
pub(crate) fn save_binary(vm: &Vm, root: ObjId) -> Vec<u8> {
    let mut w = Writer {
        vm,
        out: HEADER.to_vec(),
        stack: vec![root],
    };
    if vm.native_state::<ArrayState>(root).is_ok() {
        w.write_array_root(root);
    } else {
        w.write_map_root(root);
    }
    w.out
}

enum RootTarget {
    Dict(ObjId),
    Array(ObjId),
}

struct Reader<'a, 'b> {
    vm: &'a mut Vm,
    data: &'b [u8],
    pos: usize,
    depth: usize,
    root: Option<RootTarget>,
}

fn read_error() -> TjsThrow {
    TjsThrow::error("Read error")
}

fn invalid_argument() -> TjsThrow {
    TjsThrow::error("Invalid argument")
}

impl<'a, 'b> Reader<'a, 'b> {
    fn take(&mut self, n: usize) -> Result<&'b [u8], TjsThrow> {
        let end = self.pos.checked_add(n).ok_or_else(read_error)?;
        if end > self.data.len() {
            return Err(read_error());
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, TjsThrow> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, TjsThrow> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, TjsThrow> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, TjsThrow> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_string_units(&mut self, len: usize) -> Result<String, TjsThrow> {
        let bytes_len = len.checked_mul(2).ok_or_else(read_error)?;
        let bytes = self.take(bytes_len)?;
        let mut units = Vec::with_capacity(len);
        for c in bytes.chunks_exact(2) {
            units.push(u16::from_le_bytes([c[0], c[1]]));
        }
        Ok(String::from_utf16_lossy(&units))
    }

    fn read_string_body(&mut self, tag: u8) -> Result<String, TjsThrow> {
        let len = if tag >= TYPE_FIX_STRING_MIN && tag <= TYPE_FIX_STRING_MAX {
            (tag - TYPE_FIX_STRING_MIN) as usize
        } else if tag == TYPE_STRING8 {
            self.u8()? as usize
        } else if tag == TYPE_STRING16 {
            self.u16()? as usize
        } else if tag == TYPE_STRING32 {
            self.u32()? as usize
        } else {
            return Err(read_error());
        };
        self.read_string_units(len)
    }

    fn read_dictionary_key(&mut self) -> Result<String, TjsThrow> {
        let tag = self.u8()?;
        if tag >= TYPE_FIX_STRING_MIN && tag <= TYPE_FIX_STRING_MAX {
            self.read_string_units((tag - TYPE_FIX_STRING_MIN) as usize)
        } else if tag == TYPE_STRING8 {
            let len = self.u8()? as usize;
            self.read_string_units(len)
        } else if tag == TYPE_STRING16 {
            let len = self.u16()? as usize;
            self.read_string_units(len)
        } else if tag == TYPE_STRING32 {
            let len = self.u32()? as usize;
            self.read_string_units(len)
        } else {
            // Dictionary format requires a string key first.
            Err(read_error())
        }
    }

    fn read_map(&mut self, count: usize, top: bool) -> Result<Value, TjsThrow> {
        let target = if top {
            match &self.root {
                Some(RootTarget::Array(_)) => return Err(invalid_argument()),
                Some(RootTarget::Dict(id)) => Some(*id),
                None => None,
            }
        } else {
            None
        };
        let id = match target {
            Some(id) => id,
            None => new_dictionary_object(self.vm),
        };
        for _ in 0..count {
            let key = self.read_dictionary_key()?;
            let value = self.read_value(false)?;
            self.vm.put_prop(id, &key, value);
        }
        Ok(Value::Object(id))
    }

    fn read_array(&mut self, count: usize, top: bool) -> Result<Value, TjsThrow> {
        let target = if top {
            match &self.root {
                Some(RootTarget::Dict(_)) => return Err(invalid_argument()),
                Some(RootTarget::Array(id)) => Some(*id),
                None => None,
            }
        } else {
            None
        };
        let mut items = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            items.push(self.read_value(false)?);
        }
        match target {
            Some(id) => {
                let st = self
                    .vm
                    .native_state_mut::<ArrayState>(id)
                    .map_err(|_| read_error())?;
                st.items.extend(items);
                Ok(Value::Object(id))
            }
            None => {
                let id = new_array_object(self.vm, items);
                Ok(Value::Object(id))
            }
        }
    }

    fn read_value(&mut self, top: bool) -> Result<Value, TjsThrow> {
        if self.depth > 256 {
            return Err(read_error());
        }
        let tag = self.u8()?;
        match tag {
            TYPE_NIL => Ok(Value::Null),
            TYPE_VOID => Ok(Value::Void),
            TYPE_TRUE => Ok(Value::Integer(1)),
            TYPE_FALSE => Ok(Value::Integer(0)),
            0x00..=0x7F => Ok(Value::Integer(tag as i64)),
            0xE0..=0xFF => Ok(Value::Integer(tag as i8 as i64)),
            TYPE_STRING8 | TYPE_STRING16 | TYPE_STRING32 => {
                let s = self.read_string_body(tag)?;
                Ok(Value::string(s))
            }
            t if (TYPE_FIX_STRING_MIN..=TYPE_FIX_STRING_MAX).contains(&t) => {
                let s = self.read_string_units((t - TYPE_FIX_STRING_MIN) as usize)?;
                Ok(Value::string(s))
            }
            TYPE_FLOAT => {
                let bits = self.u32()?;
                Ok(Value::Real(f32::from_bits(bits) as f64))
            }
            TYPE_DOUBLE => {
                let bits = self.u64()?;
                Ok(Value::Real(f64::from_bits(bits)))
            }
            TYPE_UINT8 => Ok(Value::Integer(self.u8()? as i64)),
            TYPE_UINT16 => Ok(Value::Integer(self.u16()? as i64)),
            TYPE_UINT32 => Ok(Value::Integer(self.u32()? as i64)),
            TYPE_UINT64 => Ok(Value::Integer(self.u64()? as i64)),
            TYPE_INT8 => Ok(Value::Integer(self.u8()? as i8 as i64)),
            TYPE_INT16 => Ok(Value::Integer(self.u16()? as i16 as i64)),
            TYPE_INT32 => Ok(Value::Integer(self.u32()? as i32 as i64)),
            TYPE_INT64 => Ok(Value::Integer(self.u64()? as i64)),
            TYPE_RAW16 => {
                let len = self.u16()? as usize;
                let data = self.take(len)?;
                Ok(Value::Octet(data.into()))
            }
            TYPE_RAW32 => {
                let len = self.u32()? as usize;
                let data = self.take(len)?;
                Ok(Value::Octet(data.into()))
            }
            t if (TYPE_FIX_RAW_MIN..=TYPE_FIX_RAW_MAX).contains(&t) => {
                let len = (t - TYPE_FIX_RAW_MIN) as usize;
                let data = self.take(len)?;
                Ok(Value::Octet(data.into()))
            }
            TYPE_ARRAY16 => {
                let count = self.u16()? as usize;
                self.depth += 1;
                let r = self.read_array(count, top);
                self.depth -= 1;
                r
            }
            TYPE_ARRAY32 => {
                let count = self.u32()? as usize;
                self.depth += 1;
                let r = self.read_array(count, top);
                self.depth -= 1;
                r
            }
            t if (TYPE_FIX_ARRAY_MIN..=TYPE_FIX_ARRAY_MAX).contains(&t) => {
                let count = (t - TYPE_FIX_ARRAY_MIN) as usize;
                self.depth += 1;
                let r = self.read_array(count, top);
                self.depth -= 1;
                r
            }
            TYPE_MAP16 => {
                let count = self.u16()? as usize;
                self.depth += 1;
                let r = self.read_map(count, top);
                self.depth -= 1;
                r
            }
            TYPE_MAP32 => {
                let count = self.u32()? as usize;
                self.depth += 1;
                let r = self.read_map(count, top);
                self.depth -= 1;
                r
            }
            t if (TYPE_FIX_MAP_MIN..=TYPE_FIX_MAP_MAX).contains(&t) => {
                let count = (t - TYPE_FIX_MAP_MIN) as usize;
                self.depth += 1;
                let r = self.read_map(count, top);
                self.depth -= 1;
                r
            }
            _ => Err(read_error()),
        }
    }
}

/// Root target for binary structured loading.
pub(crate) enum LoadTarget {
    None,
    Dict(ObjId),
    Array(ObjId),
}

/// Parse a `KBAD100\0` structured binary image. Non-binary data yields
/// `Invalid argument` (matching the reference `loadStruct`).
pub(crate) fn load_binary(
    vm: &mut Vm,
    data: &[u8],
    target: LoadTarget,
) -> Result<Value, TjsThrow> {
    if data.len() < HEADER.len() || data[..HEADER.len()] != HEADER {
        return Err(invalid_argument());
    }
    let root = match target {
        LoadTarget::None => None,
        LoadTarget::Dict(id) => Some(RootTarget::Dict(id)),
        LoadTarget::Array(id) => Some(RootTarget::Array(id)),
    };
    let mut reader = Reader {
        vm,
        data: &data[HEADER.len()..],
        pos: 0,
        depth: 0,
        root,
    };
    reader.read_value(true)
}
