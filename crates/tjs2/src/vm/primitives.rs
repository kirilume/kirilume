//! Built-in methods on primitive string and number values.

use super::*;

impl Vm {
    // ---- built-in methods on primitives -----------------------------------

    pub(super) fn string_method(
        &mut self,
        s: Rc<str>,
        name: &str,
        args: &[Value],
    ) -> Result<Value, TjsThrow> {
        match name {
            "charAt" => {
                let i = args.first().map(ops::to_integer).unwrap_or(0);
                if i >= 0 {
                    if let Some(c) = s.chars().nth(i as usize) {
                        return Ok(Value::string(c.to_string()));
                    }
                }
                Ok(Value::string(""))
            }
            "charCodeAt" => {
                let i = args.first().map(ops::to_integer).unwrap_or(0);
                if i >= 0 {
                    if let Some(c) = s.chars().nth(i as usize) {
                        return Ok(Value::Integer(c as i64));
                    }
                }
                Ok(Value::Integer(0))
            }
            "indexOf" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                let start = args.get(1).map(ops::to_integer).unwrap_or(0).max(0) as usize;
                let byte_start = match char_byte_index(&s, start) {
                    Some(b) => b,
                    None => return Ok(Value::Integer(-1)),
                };
                let tail = &s[byte_start..];
                match tail.find(&sub) {
                    Some(byte_idx) => {
                        let rel = tail[..byte_idx].chars().count();
                        Ok(Value::Integer((start + rel) as i64))
                    }
                    None => Ok(Value::Integer(-1)),
                }
            }
            "substring" | "substr" => {
                // TJS2: substring/substr are identical: (start, count),
                // no negative indexing; out-of-range start or negative count
                // yields the empty string.
                let len = s.chars().count() as i64;
                let start = args.first().map(ops::to_integer).unwrap_or(0);
                if start < 0 || start >= len {
                    return Ok(Value::string(""));
                }
                let count = match args.get(1) {
                    Some(v) => {
                        let c = ops::to_integer(v);
                        if c < 0 {
                            return Ok(Value::string(""));
                        }
                        c.min(len - start)
                    }
                    None => len - start,
                };
                let out = if count == 0 {
                    String::new()
                } else {
                    let a = char_byte_index(&s, start as usize).unwrap_or(s.len());
                    let b = char_byte_index(&s, (start + count) as usize).unwrap_or(s.len());
                    s[a..b].to_string()
                };
                Ok(Value::string(out))
            }
            "slice" => {
                let len = s.chars().count() as i64;
                let mut a = args.first().map(ops::to_integer).unwrap_or(0);
                let mut b = args.get(1).map(ops::to_integer).unwrap_or(len);
                if a < 0 {
                    a = (len + a).max(0);
                }
                if b < 0 {
                    b = (len + b).max(0);
                }
                let a = a.clamp(0, len) as usize;
                let b = b.clamp(0, len) as usize;
                let out = if a < b {
                    let ba = char_byte_index(&s, a).unwrap_or(s.len());
                    let bb = char_byte_index(&s, b).unwrap_or(s.len());
                    s[ba..bb].to_string()
                } else {
                    String::new()
                };
                Ok(Value::string(out))
            }
            // Reference TJS2 (Kirikiri) only case-folds ASCII A-Z / a-z; full-width
            // Latin (e.g. Ａ) and other non-ASCII characters are left untouched.
            // Scripts key lookup tables with toLowerCase() and look them up by the
            // original full-width name (e.g. imagemulti.txt's ソフィーティアＡ).
            "toUpperCase" => Ok(Value::string(s.to_ascii_uppercase())),
            "toLowerCase" => Ok(Value::string(s.to_ascii_lowercase())),
            "trim" => Ok(Value::string(s.trim().to_string())),
            "sprintf" => {
                let out = crate::format::tjs_sprintf(&s, args);
                Ok(Value::string(out))
            }
            "escape" => {
                let mut out = String::new();
                for ch in s.chars() {
                    match ch {
                        '\x07' => out.push_str("\\a"),
                        '\x08' => out.push_str("\\b"),
                        '\x0c' => out.push_str("\\f"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        '\x0b' => out.push_str("\\v"),
                        '\\' => out.push_str("\\\\"),
                        '"' => out.push_str("\\\""),
                        '\'' => out.push_str("\\'"),
                        c if (c as u32) < 0x20 => out.push_str(&format!("\\x{:02x}", c as u32)),
                        c => out.push(c),
                    }
                }
                Ok(Value::string(out))
            }
            "reverse" => {
                let out: String = s.chars().rev().collect();
                Ok(Value::string(out))
            }
            "split" => {
                // string.split(pattern, reserved, purgeempty) delegates to
                // Array.split(pattern, string, reserved, purgeempty).
                if args.is_empty() {
                    return Err(TjsThrow::error("split requires a pattern"));
                }
                let pattern = args[0].clone();
                let reserved = args.get(1).cloned().unwrap_or(Value::Void);
                let purge = args.get(2).cloned().unwrap_or(Value::Void);
                let aid = crate::array::new_array_object(self, Vec::new());
                self.call_method(
                    Value::Object(aid),
                    "split",
                    vec![pattern, Value::string(s.to_string()), reserved, purge],
                )
            }
            "replace" => {
                if let Some(arg0 @ Value::Object(_)) = args.first() {
                    // string.replace(pattern, replacement) delegates to
                    // pattern.replace(string, replacement) (original TJS2).
                    let repl = args.get(1).cloned().unwrap_or(Value::Void);
                    return self.call_method(
                        arg0.clone(),
                        "replace",
                        vec![Value::string(s.to_string()), repl],
                    );
                }
                let from = args.first().map(ops::to_string).unwrap_or_default();
                let to = args.get(1).map(ops::to_string).unwrap_or_default();
                Ok(Value::string(s.replacen(from.as_str(), &to, 1)))
            }
            "startsWith" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                Ok(Value::bool(s.starts_with(sub.as_str())))
            }
            "endsWith" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                Ok(Value::bool(s.ends_with(sub.as_str())))
            }
            "repeat" => {
                let n = args.first().map(ops::to_integer).unwrap_or(0).max(0);
                let n = if n > 1_000_000 { 1_000_000 } else { n as usize };
                Ok(Value::string(s.repeat(n)))
            }
            "toString" => Ok(Value::String(s)),
            _ => Err(TjsThrow::error(format!(
                "string method '{}' is not supported",
                name
            ))),
        }
    }

    pub(super) fn number_method(
        &mut self,
        name: &str,
        recv: &Value,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {        match name {
            "toString" => Ok(Value::string(ops::to_string(recv))),
            "toFixed" => {
                let digits = args
                    .first()
                    .map(ops::to_integer)
                    .unwrap_or(0)
                    .clamp(0, 20) as usize;
                let r = ops::to_real(recv);
                Ok(Value::string(format!("{:.*}", digits, r)))
            }
            _ => Err(TjsThrow::error(format!(
                "number method '{}' is not supported",
                name
            ))),
        }
    }
}
