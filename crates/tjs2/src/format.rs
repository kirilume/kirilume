//! TJS2 `String.sprintf` formatter (port of the original TJSFormatString).
//!
//! Supports `% [flags] [width] [.prec] type` with flags `- + space # 0`,
//! width/precision (`*` or digits) and types `d i u o x X f F e E g G c s %`.

use crate::ops;
use crate::value::Value;

fn pad_text(s: &str, width: usize, left: bool) -> String {
    let len = s.chars().count();
    if len >= width {
        return s.to_string();
    }
    let pad: String = std::iter::repeat(' ').take(width - len).collect();
    if left {
        format!("{}{}", s, pad)
    } else {
        format!("{}{}", pad, s)
    }
}

fn pad_number(s: &str, width: usize, left: bool, zero: bool) -> String {
    let len = s.chars().count();
    if len >= width {
        return s.to_string();
    }
    let need = width - len;
    if zero && !left {
        let chars: Vec<char> = s.chars().collect();
        let sign_len = if chars
            .first()
            .map(|c| *c == '-' || *c == '+' || *c == ' ')
            .unwrap_or(false)
        {
            1
        } else {
            0
        };
        let zeros: String = std::iter::repeat('0').take(need).collect();
        let head: String = chars[..sign_len].iter().collect();
        let tail: String = chars[sign_len..].iter().collect();
        format!("{}{}{}", head, zeros, tail)
    } else {
        pad_text(s, width, left)
    }
}

pub(crate) fn tjs_sprintf(format: &str, args: &[Value]) -> String {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut argi = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '%' {
            out.push(c);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '%' {
            out.push('%');
            i += 2;
            continue;
        }
        // `%1` / `%2` ... positional placeholders (used by KAG's localized
        // message strings, e.g. "file %1: label %2 not found").
        if i + 1 < chars.len() && chars[i + 1].is_ascii_digit() && chars[i + 1] != '0' {
            let mut k = i + 1;
            let mut num = 0usize;
            while k < chars.len() && chars[k].is_ascii_digit() {
                num = num * 10 + (chars[k] as usize - '0' as usize);
                k += 1;
            }
            let next_is_format = k < chars.len()
                && matches!(
                    chars[k],
                    'd' | 'i'
                        | 'u'
                        | 'o'
                        | 'x'
                        | 'X'
                        | 'f'
                        | 'F'
                        | 'e'
                        | 'E'
                        | 'g'
                        | 'G'
                        | 'c'
                        | 's'
                        | '%'
                );
            if !next_is_format && num >= 1 {
                if let Some(v) = args.get(num - 1) {
                    out.push_str(&ops::to_string(v));
                }
                i = k;
                continue;
            }
        }
        let mut j = i + 1;
        let (mut left, mut plus, mut space, mut hash) = (false, false, false, false);
        while j < chars.len() {
            match chars[j] {
                '-' => left = true,
                '+' => plus = true,
                ' ' => space = true,
                '#' => hash = true,
                _ => break,
            }
            j += 1;
        }
        let mut zero = false;
        if j < chars.len() && chars[j] == '0' {
            zero = true;
            j += 1;
        }
        let mut width = 0usize;
        if j < chars.len() && chars[j] == '*' {
            let w = args.get(argi).map(ops::to_integer).unwrap_or(0);
            argi += 1;
            if w < 0 {
                left = true;
                width = (-w) as usize;
            } else {
                width = w as usize;
            }
            j += 1;
        } else {
            while j < chars.len() && chars[j].is_ascii_digit() {
                width = width * 10 + (chars[j] as usize - '0' as usize);
                j += 1;
            }
        }
        let mut prec: Option<usize> = None;
        if j < chars.len() && chars[j] == '.' {
            j += 1;
            if j < chars.len() && chars[j] == '*' {
                let pv = args.get(argi).map(ops::to_integer).unwrap_or(0);
                argi += 1;
                prec = Some(pv.max(0) as usize);
                j += 1;
            } else {
                let mut p = 0usize;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    p = p * 10 + (chars[j] as usize - '0' as usize);
                    j += 1;
                }
                prec = Some(p);
            }
        }
        if j >= chars.len() {
            break;
        }
        let ty = chars[j];
        j += 1;
        let arg = args.get(argi).cloned().unwrap_or(Value::Void);
        argi += 1;
        let body = match ty {
            'd' | 'i' | 'u' => {
                let v = ops::to_integer(&arg);
                let (neg, mag) = if ty == 'u' {
                    (false, v as u64)
                } else if v < 0 {
                    (true, v.unsigned_abs())
                } else {
                    (false, v as u64)
                };
                let mut digits = mag.to_string();
                if let Some(p) = prec {
                    if p == 0 && mag == 0 {
                        digits.clear();
                    }
                    while digits.len() < p {
                        digits.insert(0, '0');
                    }
                }
                let sign = if neg {
                    "-"
                } else if plus && ty != 'u' {
                    "+"
                } else if space && ty != 'u' {
                    " "
                } else {
                    ""
                };
                let s = format!("{}{}", sign, digits);
                pad_number(&s, width, left, zero && prec.is_none())
            }
            'x' | 'X' | 'o' => {
                let v = ops::to_integer(&arg);
                let mag = if v < 0 { v.unsigned_abs() } else { v as u64 };
                let mut digits = match ty {
                    'x' => format!("{:x}", mag),
                    'X' => format!("{:X}", mag),
                    _ => format!("{:o}", mag),
                };
                if let Some(p) = prec {
                    if p == 0 && mag == 0 {
                        digits.clear();
                    }
                    while digits.len() < p {
                        digits.insert(0, '0');
                    }
                }
                let s = if hash && mag != 0 {
                    match ty {
                        'x' => format!("0x{}", digits),
                        'X' => format!("0X{}", digits),
                        _ => format!("0{}", digits),
                    }
                } else {
                    digits
                };
                pad_number(&s, width, left, zero && prec.is_none())
            }
            'c' => {
                let code = ops::to_integer(&arg);
                let s = if code >= 0 {
                    char::from_u32(code as u32)
                        .map(|c| c.to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                pad_text(&s, width, left)
            }
            'f' | 'F' => {
                let r = ops::to_real(&arg);
                let p = prec.unwrap_or(6);
                let mut s = format!("{:.*}", p, r);
                if plus && r >= 0.0 {
                    s.insert(0, '+');
                } else if space && r >= 0.0 {
                    s.insert(0, ' ');
                }
                if ty == 'F' {
                    s = s.to_uppercase();
                }
                pad_number(&s, width, left, zero)
            }
            'e' | 'E' => {
                let r = ops::to_real(&arg);
                let p = prec.unwrap_or(6);
                let mut s = format!("{:.*e}", p, r);
                if ty == 'E' {
                    s = s.to_uppercase();
                }
                if plus && r >= 0.0 {
                    s.insert(0, '+');
                } else if space && r >= 0.0 {
                    s.insert(0, ' ');
                }
                pad_number(&s, width, left, zero)
            }
            'g' | 'G' => {
                let r = ops::to_real(&arg);
                let p = prec.unwrap_or(6).max(1);
                let mut s = format!("{:.*}", p, r);
                if s.contains('.') {
                    while s.ends_with('0') {
                        s.pop();
                    }
                    if s.ends_with('.') {
                        s.pop();
                    }
                }
                if ty == 'G' {
                    s = s.to_uppercase();
                }
                pad_text(&s, width, left)
            }
            's' => {
                let mut s = ops::to_string(&arg);
                if let Some(p) = prec {
                    s = s.chars().take(p).collect();
                }
                pad_text(&s, width, left)
            }
            other => {
                out.push('%');
                out.push(other);
                i = j;
                continue;
            }
        };
        out.push_str(&body);
        i = j;
    }
    out
}
