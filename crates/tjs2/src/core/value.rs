//! Runtime value model.
//!
//! Replaces the C++ `tTJSVariant` union + manual `vt` discriminator with a
//! plain Rust enum. The representation is still "small" (strings are refcounted
//! `Rc<str>`, objects are `Copy` generation-checked handles), so the change is
//! about safety and clarity, not about giving up value semantics.

use std::fmt;
use std::rc::Rc;

use crate::arena::ObjId;

/// A TJS2 value.
///
/// TJS2's own type set is void / integer / real / string / octet / object;
/// booleans are integers (1 / 0). `null` is an object variant whose object
/// pointer is null — distinct from `void`, falsy, `typeof null == "Object"`.
#[derive(Clone, Debug)]
pub enum Value {
    /// `void` — the TJS2 "undefined".
    Void,
    /// `null` — an object variant with a null pointer (`tvtObject`, NULL).
    Null,
    Integer(i64),
    Real(f64),
    String(Rc<str>),
    Octet(Rc<[u8]>),
    /// A handle into the VM arena. Never a raw pointer.
    Object(ObjId),
}

impl Value {
    pub fn string(s: impl Into<Rc<str>>) -> Self {
        Value::String(s.into())
    }

    pub fn bool(b: bool) -> Self {
        Value::Integer(if b { 1 } else { 0 })
    }

    pub fn is_void(&self) -> bool {
        matches!(self, Value::Void)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    pub fn as_object(&self) -> Option<ObjId> {
        match self {
            Value::Object(id) => Some(*id),
            _ => None,
        }
    }

    pub fn is_integer(&self) -> bool {
        matches!(self, Value::Integer(_))
    }

    pub fn is_real(&self) -> bool {
        matches!(self, Value::Real(_))
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Value::String(_))
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Integer(_) | Value::Real(_))
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Void => write!(f, "void"),
            Value::Null => write!(f, "(object 0000000000000000:0000000000000000)"),
            Value::Integer(i) => write!(f, "{}", i),
            Value::Real(r) => write!(f, "{}", crate::ops::real_to_string(*r)),
            Value::String(s) => write!(f, "{}", s),
            Value::Octet(b) => write!(f, "(octet {} bytes)", b.len()),
            Value::Object(id) => write!(f, "{}", crate::ops::object_identity_string(*id)),
        }
    }
}
