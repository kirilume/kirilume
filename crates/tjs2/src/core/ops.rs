//! TJS2 value conversions and operators.
//!
//! Semantics follow TJS2 rather than JavaScript where the two differ:
//! * booleans are integers 1 / 0;
//! * `/` is real division, `\` is integer (floor) division;
//! * `+` concatenates when either side is a string, otherwise adds numerically;
//! * bitwise and integer ops truncate through `to_integer`;
//! * `===` requires the same value kind, `==` coerces numbers/strings.
//!
//! No panics: division by zero returns a script error (`TjsThrow`), numeric
//! overflow wraps (`wrapping_*`), and NaN/Infinity use IEEE semantics instead
//! of Rust's debug assertions.

use crate::bytecode::{BinOp, UnOp};
use crate::error::TjsThrow;
use crate::value::Value;

/// String form of TJS2's object-null variant (`tvtObject` with NULL object
/// pointer), matching `tTJSVariant`'s debug-style representation.
pub const NULL_OBJECT_STRING: &str = "(object 0000000000000000:0000000000000000)";

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Void => false,
        Value::Null => false,
        Value::Integer(i) => *i != 0,
        Value::Real(r) => *r != 0.0 && !r.is_nan(),
        // Reference `tTJSVariant::operator bool`: strings convert through
        // `AsInteger() != 0` ("true"/"12" truthy, "false"/"abc"/"0" falsy).
        Value::String(_) => to_integer(v) != 0,
        Value::Octet(_) => true,
        Value::Object(_) => true,
    }
}

/// TJS2 numeric literal parser (`TJSParseNumber`): accepts true/false, NaN,
/// Infinity, hex (`0x`), binary (`0b`), octal (`0...`), decimal integers and
/// reals, with optional leading sign and whitespace.
pub fn parse_tjs_number(s: &str) -> Option<Value> {
    let mut t = s.trim();
    if t.is_empty() {
        return None;
    }
    let mut neg = false;
    if let Some(rest) = t.strip_prefix('+') {
        t = rest.trim_start();
    } else if let Some(rest) = t.strip_prefix('-') {
        neg = true;
        t = rest.trim_start();
    }
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let make = |v: Value| -> Value {
        if !neg {
            return v;
        }
        match v {
            Value::Integer(i) => Value::Integer(i.wrapping_neg()),
            Value::Real(r) => Value::Real(-r),
            other => other,
        }
    };
    match lower.as_str() {
        "true" => return Some(Value::Integer(if neg { 0 } else { 1 })),
        "false" => return Some(Value::Integer(0)),
        "nan" => return Some(Value::Real(f64::NAN)),
        "infinity" => {
            return Some(Value::Real(if neg {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }))
        }
        _ => {}
    }
    if let Some(hex) = lower.strip_prefix("0x") {
        if !hex.is_empty() {
            if let Ok(n) = u64::from_str_radix(hex, 16) {
                let v = n as i64;
                return Some(if neg {
                    Value::Integer(v.wrapping_neg())
                } else {
                    Value::Integer(v)
                });
            }
        }
        return None;
    }
    if let Some(bin) = lower.strip_prefix("0b") {
        if !bin.is_empty() {
            if let Ok(n) = u64::from_str_radix(bin, 2) {
                let v = n as i64;
                return Some(if neg {
                    Value::Integer(v.wrapping_neg())
                } else {
                    Value::Integer(v)
                });
            }
        }
        return None;
    }
    if lower.starts_with('0') && lower.len() > 1 && !lower.starts_with("0.") && !lower.starts_with("0e")
    {
        if lower.chars().all(|c| ('0'..='7').contains(&c)) {
            if let Ok(n) = u64::from_str_radix(&lower, 8) {
                let v = n as i64;
                return Some(if neg {
                    Value::Integer(v.wrapping_neg())
                } else {
                    Value::Integer(v)
                });
            }
        }
        // Non-octal digit after leading 0: TJS stops the octal parse at the
        // first invalid digit.
        let mut prefix = String::new();
        for c in lower.chars() {
            if ('0'..='7').contains(&c) {
                prefix.push(c);
            } else {
                break;
            }
        }
        if !prefix.is_empty() {
            if let Ok(n) = u64::from_str_radix(&prefix, 8) {
                let v = n as i64;
                return Some(if neg {
                    Value::Integer(v.wrapping_neg())
                } else {
                    Value::Integer(v)
                });
            }
        }
        return None;
    }
    if lower.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = lower.parse::<i64>() {
            return Some(make(Value::Integer(n)));
        }
    }
    if let Ok(f) = lower.parse::<f64>() {
        return Some(make(Value::Real(f)));
    }
    None
}

pub fn to_integer(v: &Value) -> i64 {
    match v {
        Value::Void => 0,
        Value::Null => 0,
        Value::Integer(i) => *i,
        Value::Real(r) => {
            if r.is_nan() {
                0
            } else if *r >= i64::MAX as f64 {
                i64::MAX
            } else if *r <= i64::MIN as f64 {
                i64::MIN
            } else {
                *r as i64
            }
        }
        Value::String(s) => match parse_tjs_number(s) {
            Some(Value::Integer(i)) => i,
            Some(Value::Real(r)) => {
                if r.is_nan() {
                    0
                } else if r >= i64::MAX as f64 {
                    i64::MAX
                } else if r <= i64::MIN as f64 {
                    i64::MIN
                } else {
                    r as i64
                }
            }
            _ => 0,
        },
        Value::Octet(_) => 0,
        Value::Object(_) => 0,
    }
}

pub fn to_real(v: &Value) -> f64 {
    match v {
        Value::Void => 0.0,
        Value::Null => 0.0,
        Value::Integer(i) => *i as f64,
        Value::Real(r) => *r,
        Value::String(s) => match parse_tjs_number(s) {
            Some(Value::Integer(i)) => i as f64,
            Some(Value::Real(r)) => r,
            _ => 0.0,
        },
        Value::Octet(_) => 0.0,
        Value::Object(_) => 0.0,
    }
}

/// TJS2 real-to-string conversion (`TJSRealToString`): special values use
/// the original spellings (`+0.0`, `-0.0`, `+Infinity`, `-Infinity`, `NaN`),
/// other values use C `%.15lg` formatting.
pub fn real_to_string(r: f64) -> String {
    if r.is_nan() {
        return "NaN".to_string();
    }
    if r.is_infinite() {
        return if r.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "+Infinity".to_string()
        };
    }
    if r == 0.0 {
        return if r.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "+0.0".to_string()
        };
    }
    let neg = r < 0.0;
    let abs = r.abs();
    let sci = format!("{:.14e}", abs);
    let Some((mant, exp_str)) = sci.split_once('e') else {
        return format!("{}", r);
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return format!("{}", r);
    };
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let mut body = if exp < -4 || exp >= 15 {
        let trimmed = digits.trim_end_matches('0');
        let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
        let mut s = String::new();
        s.push(trimmed.chars().next().unwrap_or('0'));
        if trimmed.len() > 1 {
            s.push('.');
            s.push_str(&trimmed[1..]);
        }
        s.push('e');
        s.push(if exp < 0 { '-' } else { '+' });
        let ae = exp.abs();
        if ae < 10 {
            s.push('0');
        }
        s.push_str(&ae.to_string());
        s
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if int_len >= digits.len() {
            let mut int_part = digits.clone();
            int_part.push_str(&"0".repeat(int_len - digits.len()));
            int_part
        } else {
            let int_part = &digits[..int_len];
            let frac = digits[int_len..].trim_end_matches('0');
            if frac.is_empty() {
                int_part.to_string()
            } else {
                format!("{}.{}", int_part, frac)
            }
        }
    } else {
        let zeros = (-exp - 1) as usize;
        let frac = digits.trim_end_matches('0');
        format!("0.{}{}", "0".repeat(zeros), frac)
    };
    if neg {
        body.insert(0, '-');
    }
    body
}

/// TJS2 `TJSObjectToString`: the original stringifies object closures as
/// `(object %p:%p)`. The arena handle is stable for a live object, so a
/// synthetic pointer-like identity keeps Dictionary object keys distinct the
/// same way original engine addresses do.
pub fn object_identity_string(id: crate::ObjId) -> String {
    let ptr = 0x0000_0100_0000_0000u64
        | (((id.generation() as u64) & 0xFFFF) << 44)
        | ((id.index() as u64) << 4);
    format!("(object {:016X}:{:016X})", ptr, ptr)
}

pub fn to_string(v: &Value) -> String {
    match v {
        // TJS2: void's AsString() is the null variant string, i.e. "".
        Value::Void => String::new(),
        Value::Null => NULL_OBJECT_STRING.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Real(r) => real_to_string(*r),
        Value::String(s) => s.to_string(),
        Value::Octet(b) => {
            let mut out = String::with_capacity(b.len());
            for byte in b.iter() {
                out.push(*byte as char);
            }
            out
        }
        Value::Object(id) => object_identity_string(*id),
    }
}

/// TJS2 `typeof` result names (original `TypeOf`: capitalized except `void`).
pub fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Void => "void",
        Value::Null => "Object",
        Value::Integer(_) => "Integer",
        Value::Real(_) => "Real",
        Value::String(_) => "String",
        Value::Octet(_) => "Octet",
        Value::Object(_) => "Object",
    }
}

pub fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Void, Value::Void) => true,
        (Value::Null, Value::Null) => true,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Real(x), Value::Real(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Octet(x), Value::Octet(y)) => x == y,
        (Value::Object(x), Value::Object(y)) => x == y,
        _ => false,
    }
}

/// TJS2 `==` (NormalCompare): same types compare by value; if either side is
/// a string both are compared as strings; `void` equals integer/real zero.
pub fn loose_eq(a: &Value, b: &Value) -> bool {
    // `null` only equals `null` (never `void`, numbers or strings).
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        return matches!((a, b), (Value::Null, Value::Null));
    }
    if matches!(a, Value::Object(_)) || matches!(b, Value::Object(_)) {
        return strict_eq(a, b);
    }
    match (a, b) {
        (Value::String(x), Value::String(y)) => x == y,
        (Value::String(_), _) | (_, Value::String(_)) => {
            match (string_for_compare(a), string_for_compare(b)) {
                (Some(x), Some(y)) => x == y,
                (None, None) => true,
                _ => false,
            }
        }
        (Value::Void, Value::Void) => true,
        (Value::Void, Value::Integer(i)) | (Value::Integer(i), Value::Void) => *i == 0,
        (Value::Void, Value::Real(r)) | (Value::Real(r), Value::Void) => *r == 0.0,
        (Value::Void, _) | (_, Value::Void) => false,
        (Value::Octet(x), Value::Octet(y)) => x == y,
        (Value::Octet(_), _) | (_, Value::Octet(_)) => false,
        _ => {
            // Number-ish: compare numerically. NaN never equals anything.
            let x = to_real(a);
            let y = to_real(b);
            x == y
        }
    }
}

fn string_for_compare(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Real(r) => Some(to_string(&Value::Real(*r))),
        Value::Octet(b) => Some(to_string(&Value::Octet(b.clone()))),
        // TJS2's AsString() yields a null variant string for void, which
        // compares equal to the empty string (both have a null pointer).
        Value::Void => Some(String::new()),
        Value::Null => Some(NULL_OBJECT_STRING.to_string()),
        Value::Object(_) => None,
    }
}

/// TJS2 numeric conversion (`tTJSVariant::tonumber`): strings parse as an
/// integer when possible (decimal or 0x hex), otherwise as a real; invalid
/// strings / void / octet become integer 0.
pub fn to_number_value(v: &Value) -> Value {
    match v {
        Value::Integer(i) => Value::Integer(*i),
        Value::Real(r) => Value::Real(*r),
        Value::Void => Value::Integer(0),
        Value::Null => Value::Integer(0),
        Value::String(s) => parse_tjs_number(s).unwrap_or(Value::Integer(0)),
        Value::Octet(_) => Value::Integer(0),
        Value::Object(_) => Value::Real(f64::NAN),
    }
}

pub fn unary(op: UnOp, v: &Value) -> Value {
    match op {
        UnOp::Neg => match to_number_value(v) {
            Value::Integer(i) => Value::Integer(i.wrapping_neg()),
            Value::Real(r) => Value::Real(-r),
            other => Value::Real(-to_real(&other)),
        },
        UnOp::ToNumber => to_number_value(v),
        UnOp::Not => Value::Integer(if truthy(v) { 0 } else { 1 }),
        UnOp::BitNot => Value::Integer(!to_integer(v)),
        UnOp::TypeOf => Value::string(type_of(v)),
        UnOp::TypeOfOrUndefined => {
            if matches!(v, Value::Void) {
                Value::string("undefined")
            } else {
                Value::string(type_of(v))
            }
        }
        UnOp::CharCode => {
            let code = match v {
                Value::String(s) => s.chars().next().map(|c| c as u32 as i64).unwrap_or(0),
                Value::Void => 0,
                other => to_string(other)
                    .chars()
                    .next()
                    .map(|c| c as u32 as i64)
                    .unwrap_or(0),
            };
            Value::Integer(code)
        }
        UnOp::CharFrom => {
            let s = u32::try_from(to_integer(v))
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_default();
            Value::string(s)
        }
        UnOp::ToInt => Value::Integer(to_integer(v)),
        UnOp::ToReal => Value::Real(to_real(v)),
        UnOp::ToString => Value::string(to_string(v)),
        UnOp::ToOctet => match v {
            Value::Octet(b) => Value::Octet(b.clone()),
            other => {
                let bytes: Vec<u8> = to_string(other).chars().map(|c| c as u8).collect();
                Value::Octet(bytes.into())
            }
        },
    }
}

fn as_int_result(value: Value, op: BinOp) -> Value {
    match (value, op) {
        (Value::Integer(a), BinOp::Idiv) => Value::Integer(a),
        (v, _) => v,
    }
}

pub fn binary(op: BinOp, a: &Value, b: &Value) -> Result<Value, TjsThrow> {
    use BinOp::*;
    let out = match op {
        InstanceOf => return Err(TjsThrow::error("instanceof is handled by the VM")),
        Add => {
            if let (Value::String(x), Value::String(y)) = (a, b) {
                let mut out = String::with_capacity(x.len() + y.len());
                out.push_str(x);
                out.push_str(y);
                Value::String(out.into())
            } else if matches!(a, Value::String(_)) || matches!(b, Value::String(_)) {
                let x = to_string(a);
                let y = to_string(b);
                let mut out = String::with_capacity(x.len() + y.len());
                out.push_str(&x);
                out.push_str(&y);
                Value::String(out.into())
            } else if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
                Value::Integer(x.wrapping_add(*y))
            } else {
                Value::Real(to_real(a) + to_real(b))
            }
        }
        Sub => {
            if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
                Value::Integer(x.wrapping_sub(*y))
            } else {
                Value::Real(to_real(a) - to_real(b))
            }
        }
        Mul => {
            if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
                Value::Integer(x.wrapping_mul(*y))
            } else {
                Value::Real(to_real(a) * to_real(b))
            }
        }
        Div => Value::Real(to_real(a) / to_real(b)),
        Idiv => {
            let x = to_real(a);
            let y = to_real(b);
            if y == 0.0 {
                return Err(TjsThrow::error("division by zero"));
            }
            Value::Integer((x / y).floor() as i64)
        }
        Mod => {
            if let (Value::Integer(x), Value::Integer(y)) = (a, b) {
                if *y == 0 {
                    return Err(TjsThrow::error("division by zero"));
                }
                Value::Integer(x.wrapping_rem(*y))
            } else {
                Value::Real(to_real(a) % to_real(b))
            }
        }
        BitAnd => Value::Integer(to_integer(a) & to_integer(b)),
        BitOr => Value::Integer(to_integer(a) | to_integer(b)),
        BitXor => Value::Integer(to_integer(a) ^ to_integer(b)),
        Shl => Value::Integer(to_integer(a).wrapping_shl((to_integer(b) & 63) as u32)),
        Shr => Value::Integer(to_integer(a).wrapping_shr((to_integer(b) & 63) as u32)),
        Ushr => {
            let x = to_integer(a) as u64;
            let s = (to_integer(b) & 63) as u32;
            Value::Integer((x >> s) as i64)
        }
        LAnd => Value::bool(truthy(a) && truthy(b)),
        LOr => Value::bool(truthy(a) || truthy(b)),
        Eq => Value::bool(loose_eq(a, b)),
        Neq => Value::bool(!loose_eq(a, b)),
        StrictEq => Value::bool(strict_eq(a, b)),
        StrictNeq => Value::bool(!strict_eq(a, b)),
        Lt | Le | Gt | Ge => {
            let ord = match (a, b) {
                (Value::String(x), Value::String(y)) => x.cmp(y),
                _ => {
                    let x = to_real(a);
                    let y = to_real(b);
                    match x.partial_cmp(&y) {
                        Some(o) => o,
                        None => {
                            // NaN: every comparison is false.
                            return Ok(Value::Integer(0));
                        }
                    }
                }
            };
            let r = match op {
                Lt => ord.is_lt(),
                Le => ord.is_le(),
                Gt => ord.is_gt(),
                Ge => ord.is_ge(),
                _ => unreachable!(),
            };
            Value::bool(r)
        }
    };
    Ok(as_int_result(out, op))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_division_is_real_but_backslash_floors() {
        assert!(matches!(binary(BinOp::Div, &Value::Integer(5), &Value::Integer(2)).unwrap(), Value::Real(r) if r == 2.5));
        assert!(matches!(binary(BinOp::Idiv, &Value::Integer(5), &Value::Integer(2)).unwrap(), Value::Integer(2)));
        assert!(matches!(binary(BinOp::Idiv, &Value::Integer(-5), &Value::Integer(2)).unwrap(), Value::Integer(-3)));
    }

    #[test]
    fn addition_concatenates_when_either_side_is_string() {
        let v = binary(BinOp::Add, &Value::Integer(1), &Value::string("2")).unwrap();
        assert_eq!(to_string(&v), "12");
    }

    #[test]
    fn division_by_zero_is_a_script_error_not_a_panic() {
        assert!(binary(BinOp::Mod, &Value::Integer(1), &Value::Integer(0)).is_err());
        assert!(binary(BinOp::Idiv, &Value::Integer(1), &Value::Integer(0)).is_err());
    }
}
