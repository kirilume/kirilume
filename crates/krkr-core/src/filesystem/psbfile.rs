//! PSB container support for the `psbfile.dll` plugin semantics
//! (`engine/krkr/src/plugins/psbfile`: PSBFile.cpp / PSBData.cpp / PSBMedia.cpp).
//!
//! `PsbFileData` parses `.psb` files (MDF-compressed or raw), exposes the TJS
//! `PSBFile.root` value tree and serves resource chunks to the storage layer
//! under `psb://<file>/<key>` media names.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;

use emote::psb::{Kind, PsbReader};
use tjs2::{Value, Vm};

pub struct PsbFileData {
    psb: PsbReader,
    /// Resource key (object member name) -> (chunk index, extra-chunk flag).
    resources: RefCell<HashMap<String, (usize, bool)>>,
}

impl PsbFileData {
    pub fn load(raw: &[u8]) -> Option<Self> {
        if raw.len() < 9 {
            return None;
        }
        let data = if is_mdf_signature(raw) {
            inflate_mdf(raw)?
        } else {
            raw.to_vec()
        };
        let mut psb = PsbReader::new();
        if psb.load(&data, false).is_err() {
            return None;
        }
        let mut resources = HashMap::new();
        collect_resources(&psb, psb.root_offset(), "", &mut resources, 0);
        Some(PsbFileData {
            psb,
            resources: RefCell::new(resources),
        })
    }

    pub fn version(&self) -> u16 {
        self.psb.header().version
    }

    /// Read a resource chunk registered during the root walk.
    pub fn resource(&self, key: &str) -> Option<Vec<u8>> {
        let (idx, extra) = *self.resources.borrow().get(key)?;
        self.psb.chunk_bytes(idx, extra).map(|b| b.to_vec())
    }

    /// Build the TJS value tree returned by `PSBFile.root` (reference
    /// `tTJSNI_PsbFile::readAllObjs`).
    pub fn root_value(&self, vm: &mut Vm) -> Value {
        let mut resources = self.resources.borrow_mut();
        build_value(vm, &self.psb, self.psb.root_offset(), "", &mut resources, 0)
    }
}

fn is_mdf_signature(b: &[u8]) -> bool {
    if b.len() < 4 {
        return false;
    }
    let lower = |c: u8| if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c };
    lower(b[0]) == b'M' && lower(b[1]) == b'D' && lower(b[2]) == b'F'
}

fn inflate_mdf(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 8 {
        return None;
    }
    let size = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    if size > 512 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    let mut dec = flate2::read::ZlibDecoder::new(&raw[8..]);
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

fn is_resource(kind: Kind) -> bool {
    kind >= Kind::ResourceN1 && kind <= Kind::ResourceN4
}

fn is_extra_chunk(kind: Kind) -> bool {
    kind >= Kind::ExtraChunkN1 && kind <= Kind::ExtraChunkN4
}

fn collect_resources(
    psb: &PsbReader,
    off: u32,
    key: &str,
    out: &mut HashMap<String, (usize, bool)>,
    depth: u32,
) {
    if depth > 64 {
        return;
    }
    let kind = psb.kind_at(off);
    if kind == Kind::List {
        if let Some(items) = psb.list_items(off) {
            for it in items {
                collect_resources(psb, it, "", out, depth + 1);
            }
        }
    } else if kind == Kind::Objects {
        if let Some((keys, vals)) = psb.object_entries(off) {
            for (name, v) in keys.iter().zip(vals.iter()) {
                collect_resources(psb, *v, name, out, depth + 1);
            }
        }
    } else if is_resource(kind) || is_extra_chunk(kind) {
        if !key.is_empty() {
            if let Some((idx, extra)) = psb.read_resource(off) {
                if idx >= 0 {
                    out.entry(key.to_string()).or_insert((idx as usize, extra));
                }
            }
        }
    }
}

fn build_value(
    vm: &mut Vm,
    psb: &PsbReader,
    off: u32,
    key: &str,
    resources: &mut HashMap<String, (usize, bool)>,
    depth: u32,
) -> Value {
    if depth > 64 {
        return Value::Void;
    }
    let kind = psb.kind_at(off);
    if kind == Kind::None || kind == Kind::Null {
        return Value::Void;
    }
    if kind == Kind::False {
        return Value::bool(false);
    }
    if kind == Kind::True {
        return Value::bool(true);
    }
    if kind >= Kind::NumberN0 && kind <= Kind::NumberN8 {
        return Value::Integer(psb.read_int(off).unwrap_or(0));
    }
    if kind == Kind::Float0 {
        return Value::Real(0.0);
    }
    if kind == Kind::Float || kind == Kind::Double {
        return Value::Real(psb.read_double(off).unwrap_or(0.0));
    }
    if kind >= Kind::ArrayN1 && kind <= Kind::ArrayN8 {
        let items: Vec<Value> = psb
            .array_values(off)
            .unwrap_or_default()
            .into_iter()
            .map(|v| Value::Integer(v as i32 as i64))
            .collect();
        return tjs2::new_array(vm, items);
    }
    if kind >= Kind::StringN1 && kind <= Kind::StringN4 {
        return Value::string(psb.read_string(off).unwrap_or_default());
    }
    if is_resource(kind) {
        if key.is_empty() {
            return Value::Void;
        }
        if let Some((idx, extra)) = psb.read_resource(off) {
            if idx >= 0 {
                resources
                    .entry(key.to_string())
                    .or_insert((idx as usize, extra));
                if let Some(bytes) = psb.chunk_bytes(idx as usize, false) {
                    return Value::Octet(Rc::from(bytes));
                }
            }
        }
        return Value::Void;
    }
    if is_extra_chunk(kind) {
        if key.is_empty() {
            return Value::Void;
        }
        if let Some((idx, extra)) = psb.read_resource(off) {
            if idx >= 0 {
                resources
                    .entry(key.to_string())
                    .or_insert((idx as usize, extra));
            }
        }
        return Value::Void;
    }
    if kind == Kind::List {
        let vals = psb.list_items(off).unwrap_or_default();
        let mut items = Vec::with_capacity(vals.len());
        for v in vals {
            items.push(build_value(vm, psb, v, "", resources, depth + 1));
        }
        return tjs2::new_array(vm, items);
    }
    if kind == Kind::Objects {
        let dict = tjs2::new_dictionary(vm);
        if let Some((keys, vals)) = psb.object_entries(off) {
            for (k, v) in keys.iter().zip(vals.iter()) {
                let val = build_value(vm, psb, *v, k, resources, depth + 1);
                let _ = vm.set_prop_value(&dict, k, val);
            }
        }
        return dict;
    }
    Value::Void
}
