//! TJS2 `Array.pack(template)` / `octet.unpack(template)` implementation,
//! ported from the reference `tjsOctPack.cpp`.
//!
//! Supported template characters and their lengths follow the original
//! `OctPackType` table. `*` selects "until the end of the argument list"
//! (pack) or "until the end of the data" (unpack).

use crate::error::TjsThrow;
use crate::{ops, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ascii,
    AsciiSpace,
    BitLsb,
    BitMsb,
    Char,
    UChar,
    Double,
    Float,
    HexLow,
    HexHigh,
    Int,
    UInt,
    Long,
    ULong,
    NetShort,
    NetLong,
    Pointer,
    PointerFixed,
    Short,
    UShort,
    LeShort,
    LeLong,
    Uuencode,
    Ber,
    Null,
    BackUp,
    Fill,
    Base64,
}

struct Entry {
    kind: Kind,
    len: i64,
}

fn kind_of(c: char) -> Option<Kind> {
    Some(match c {
        'a' => Kind::Ascii,
        'A' => Kind::AsciiSpace,
        'b' => Kind::BitLsb,
        'B' => Kind::BitMsb,
        'c' => Kind::Char,
        'C' => Kind::UChar,
        'd' => Kind::Double,
        'f' => Kind::Float,
        'h' => Kind::HexLow,
        'H' => Kind::HexHigh,
        'i' => Kind::Int,
        'I' => Kind::UInt,
        'l' => Kind::Long,
        'L' => Kind::ULong,
        'n' => Kind::NetShort,
        'N' => Kind::NetLong,
        'p' => Kind::Pointer,
        'P' => Kind::PointerFixed,
        's' => Kind::Short,
        'S' => Kind::UShort,
        'v' => Kind::LeShort,
        'V' => Kind::LeLong,
        'u' => Kind::Uuencode,
        'w' => Kind::Ber,
        'x' => Kind::Null,
        'X' => Kind::BackUp,
        '@' => Kind::Fill,
        'm' => Kind::Base64,
        _ => return None,
    })
}

fn parse_template(template: &str) -> Result<Vec<Entry>, TjsThrow> {
    let chars: Vec<char> = template.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let Some(kind) = kind_of(c) else {
            return Err(TjsThrow::error(format!(
                "unknown pack/unpack template character '{}'",
                c
            )));
        };
        i += 1;
        let len;
        if i < chars.len() {
            if chars[i] == '*' {
                i += 1;
                len = -1;
            } else if chars[i].is_ascii_digit() {
                let mut num: i64 = 0;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    num = num.wrapping_mul(10).wrapping_add((chars[i] as u8 - b'0') as i64);
                    i += 1;
                }
                len = num;
            } else {
                len = 1;
            }
        } else {
            len = 1;
        }
        out.push(Entry { kind, len });
    }
    Ok(out)
}

fn ascii_to_bin(out: &mut Vec<u8>, arg: &str, fill: u8, len: i64) {
    let bytes = arg.as_bytes();
    let len = if len < 0 { bytes.len() as i64 } else { len };
    let mut i = 0i64;
    while i < len {
        let idx = i as usize;
        if idx >= bytes.len() {
            break;
        }
        let b = bytes[idx];
        if b == 0 {
            break;
        }
        out.push(b);
        i += 1;
    }
    while i < len {
        out.push(fill);
        i += 1;
    }
}

fn bitstring_to_bin(out: &mut Vec<u8>, arg: &str, mtol: bool, len: i64) -> Result<(), TjsThrow> {
    let chars: Vec<char> = arg.chars().collect();
    let len = if len < 0 { chars.len() as i64 } else { len };
    let mut val: u8 = 0;
    let mut pos: i32 = if mtol { 7 } else { 0 };
    let mut i = 0i64;
    while i < len && (i as usize) < chars.len() {
        match chars[i as usize] {
            '0' => {}
            '1' => val |= 1 << pos,
            _ => return Err(TjsThrow::error("unknown bit string character")),
        }
        if mtol {
            if pos == 0 {
                out.push(val);
                pos = 7;
                val = 0;
            } else {
                pos -= 1;
            }
        } else if pos == 7 {
            out.push(val);
            pos = 0;
            val = 0;
        } else {
            pos += 1;
        }
        i += 1;
    }
    if mtol {
        if pos < 7 {
            out.push(val);
        }
    } else if pos != 0 {
        out.push(val);
    }
    Ok(())
}

fn hex_nibble(c: char) -> Result<u8, TjsThrow> {
    // Reference accepts 'A'..'E' but not 'F' (an upstream typo); keep the
    // reference behavior for compatibility.
    match c {
        '0'..='9' => Ok((c as u8) - b'0'),
        'a'..='f' => Ok((c as u8) - b'a' + 10),
        'A'..='E' => Ok((c as u8) - b'A' + 10),
        _ => Err(TjsThrow::error("unknown hex string character")),
    }
}

fn hex_to_bin(out: &mut Vec<u8>, arg: &str, mtol: bool, len: i64) -> Result<(), TjsThrow> {
    let chars: Vec<char> = arg.chars().collect();
    let len = if len < 0 { chars.len() as i64 } else { len };
    let mut val: u8 = 0;
    let mut pos: i32 = 0;
    let mut i = 0i64;
    if mtol {
        pos = 1;
        while i < len && (i as usize) < chars.len() {
            let n = hex_nibble(chars[i as usize])?;
            val |= n << (pos * 4);
            if pos == 0 {
                out.push(val);
                pos = 1;
                val = 0;
            } else {
                pos -= 1;
            }
            i += 1;
        }
        if pos < 1 {
            out.push(val);
        }
    } else {
        while i < len && (i as usize) < chars.len() {
            let n = hex_nibble(chars[i as usize])?;
            val |= n << (pos * 4);
            if pos != 0 {
                out.push(val);
                pos = 0;
                val = 0;
            } else {
                pos += 1;
            }
            i += 1;
        }
        if pos != 0 {
            out.push(val);
        }
    }
    Ok(())
}

fn pack_number_le(
    out: &mut Vec<u8>,
    args: &[Value],
    argindex: &mut i64,
    len: i64,
    nbytes: usize,
    signed: bool,
) {
    let numargs = args.len() as i64;
    let mut len = len;
    if len < 0 {
        len = numargs - *argindex;
    }
    if *argindex + len > numargs {
        len = numargs - *argindex;
    }
    for a in 0..len.max(0) {
        let v = &args[(*argindex + a) as usize];
        let raw: u64 = if signed {
            (ops::to_integer(v) as i64 as u32) as u64
        } else {
            (ops::to_integer(v) as u32) as u64
        };
        for i in 0..nbytes {
            out.push(((raw >> (i * 8)) & 0xff) as u8);
        }
    }
    *argindex += len - 1;
}

fn pack_number_be(out: &mut Vec<u8>, args: &[Value], argindex: &mut i64, len: i64, nbytes: usize) {
    let numargs = args.len() as i64;
    let mut len = len;
    if len < 0 {
        len = numargs - *argindex;
    }
    if *argindex + len > numargs {
        len = numargs - *argindex;
    }
    for a in 0..len.max(0) {
        let v = &args[(*argindex + a) as usize];
        let raw: u64 = (ops::to_integer(v) as i64) as u64;
        for i in 0..nbytes {
            out.push(((raw >> ((nbytes - 1 - i) * 8)) & 0xff) as u8);
        }
    }
    *argindex += len - 1;
}

fn pack_float(out: &mut Vec<u8>, args: &[Value], argindex: &mut i64, len: i64, width: usize) {
    let numargs = args.len() as i64;
    let mut len = len;
    if len < 0 {
        len = numargs - *argindex;
    }
    if *argindex + len > numargs {
        len = numargs - *argindex;
    }
    for a in 0..len.max(0) {
        let v = &args[(*argindex + a) as usize];
        let r = ops::to_real(v);
        if width == 8 {
            out.extend_from_slice(&r.to_le_bytes());
        } else {
            out.extend_from_slice(&(r as f32).to_le_bytes());
        }
    }
    *argindex += len - 1;
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_val(c: u8) -> u8 {
    match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => 0,
    }
}

fn decode_base64(out: &mut Vec<u8>, input: &str) {
    let data = input.as_bytes();
    let len = data.len();
    if len < 4 {
        return;
    }
    let mut dptr = 0usize;
    let len_4 = len - 4;
    while dptr < len_4 {
        let a = b64_val(data[dptr]);
        let b = b64_val(data[dptr + 1]);
        let c = b64_val(data[dptr + 2]);
        let d = b64_val(data[dptr + 3]);
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
        dptr += 4;
    }
    let get = |i: usize| -> u8 { data.get(i).copied().unwrap_or(0) };
    let a = b64_val(get(dptr));
    let b = b64_val(get(dptr + 1));
    out.push((a << 2) | (b >> 4));
    dptr += 1;
    let mut tmp = b64_val(get(dptr)) << 4;
    dptr += 1;
    if get(dptr) != b'=' {
        tmp |= b64_val(get(dptr)) >> 2;
        out.push(tmp);
        tmp = b64_val(get(dptr)) << 6;
        dptr += 1;
        if get(dptr) != b'=' {
            tmp |= b64_val(get(dptr));
            out.push(tmp);
        }
    }
}

fn encode_base64(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut i = 0usize;
    while i + 3 <= data.len() {
        let b0 = data[i];
        let b1 = data[i + 1];
        let b2 = data[i + 2];
        out.push(B64[(b0 >> 2) as usize] as char);
        out.push(B64[(((b0 << 4) & 0x30) | ((b1 >> 4) & 0x0f)) as usize] as char);
        out.push(B64[(((b1 << 2) & 0x3c) | ((b2 >> 6) & 0x03)) as usize] as char);
        out.push(B64[(b2 & 0x3f) as usize] as char);
        i += 3;
    }
    match data.len() % 3 {
        2 => {
            let b0 = data[i];
            let b1 = data[i + 1];
            out.push(B64[(b0 >> 2) as usize] as char);
            out.push(B64[(((b0 << 4) & 0x30) | ((b1 >> 4) & 0x0f)) as usize] as char);
            out.push(B64[((b1 << 2) & 0x3c) as usize] as char);
            out.push('=');
        }
        1 => {
            let b0 = data[i];
            out.push(B64[(b0 >> 2) as usize] as char);
            out.push(B64[((b0 << 4) & 0x30) as usize] as char);
            out.push('=');
            out.push('=');
        }
        _ => {}
    }
    out
}

fn pack_impl(template: &str, args: &[Value]) -> Result<Vec<u8>, TjsThrow> {
    let templ = parse_template(template)?;
    let numargs = args.len() as i64;
    let mut result = Vec::new();
    let count = templ.len() as i64;
    let mut argindex: i64 = 0;
    let mut i: i64 = 0;
    while i < count && argindex < numargs {
        let entry = &templ[i as usize];
        let len = entry.len;
        match entry.kind {
            Kind::Ascii => {
                ascii_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), 0, len);
            }
            Kind::AsciiSpace => {
                ascii_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), b' ', len);
            }
            Kind::BitLsb => {
                bitstring_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), false, len)?;
            }
            Kind::BitMsb => {
                bitstring_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), true, len)?;
            }
            Kind::Char => {
                pack_number_le(&mut result, args, &mut argindex, len, 1, true);
            }
            Kind::UChar => {
                pack_number_le(&mut result, args, &mut argindex, len, 1, false);
            }
            Kind::Double => {
                pack_float(&mut result, args, &mut argindex, len, 8);
            }
            Kind::Float => {
                pack_float(&mut result, args, &mut argindex, len, 4);
            }
            Kind::HexLow => {
                hex_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), false, len)?;
            }
            Kind::HexHigh => {
                hex_to_bin(&mut result, &ops::to_string(&args[argindex as usize]), true, len)?;
            }
            Kind::Int | Kind::Long => {
                pack_number_le(&mut result, args, &mut argindex, len, 4, true);
            }
            Kind::UInt | Kind::ULong => {
                pack_number_le(&mut result, args, &mut argindex, len, 4, false);
            }
            Kind::NetShort => {
                pack_number_be(&mut result, args, &mut argindex, len, 2);
            }
            Kind::NetLong => {
                pack_number_be(&mut result, args, &mut argindex, len, 4);
            }
            Kind::Pointer | Kind::PointerFixed => {
                // TODO in the reference implementation: no bytes emitted.
            }
            Kind::Short => {
                pack_number_le(&mut result, args, &mut argindex, len, 2, true);
            }
            Kind::UShort | Kind::LeShort => {
                pack_number_le(&mut result, args, &mut argindex, len, 2, false);
            }
            Kind::LeLong => {
                pack_number_le(&mut result, args, &mut argindex, len, 4, false);
            }
            Kind::Uuencode => return Err(TjsThrow::error("uuencode is not supported")),
            Kind::Ber => return Err(TjsThrow::error("BER is not supported")),
            Kind::Null => {
                if len > 0 {
                    result.resize(result.len() + len as usize, 0);
                }
                argindex -= 1;
            }
            Kind::BackUp => {
                if len > 0 {
                    for _ in 0..len {
                        result.pop();
                    }
                }
                argindex -= 1;
            }
            Kind::Fill => {
                if len >= 0 {
                    let count = result.len();
                    if (len as usize) > count {
                        result.resize(len as usize, 0);
                    }
                }
                argindex -= 1;
            }
            Kind::Base64 => {
                let text = ops::to_string(&args[argindex as usize]);
                decode_base64(&mut result, &text);
            }
        }
        if len >= 0 {
            i += 1;
        }
        argindex += 1;
    }
    Ok(result)
}

fn signed_from_le(bytes: &[u8], width: usize) -> i64 {
    let mut raw: u64 = 0;
    for (i, b) in bytes.iter().enumerate().take(width) {
        raw |= (*b as u64) << (i * 8);
    }
    match width {
        1 => (raw as u8 as i8) as i64,
        2 => (raw as u16 as i16) as i64,
        4 => (raw as u32 as i32) as i64,
        _ => raw as i64,
    }
}

fn unsigned_from_le(bytes: &[u8], width: usize) -> u64 {
    let mut raw: u64 = 0;
    for (i, b) in bytes.iter().enumerate().take(width) {
        raw |= (*b as u64) << (i * 8);
    }
    raw
}

fn unsigned_from_be(bytes: &[u8], width: usize) -> u64 {
    let mut raw: u64 = 0;
    for (i, b) in bytes.iter().enumerate().take(width) {
        raw |= (*b as u64) << ((width - 1 - i) * 8);
    }
    raw
}

/// Read `count * width` bytes little-endian, emitting a value per `width`
/// bytes (a trailing partial group is padded with zero high bytes).
fn unpack_groups_le(data: &[u8], cur: &mut usize, len: i64, width: usize) -> Vec<Vec<u8>> {
    let remain = data.len().saturating_sub(*cur);
    let groups = if len < 0 {
        (remain + width - 1) / width
    } else {
        len as usize
    };
    let total = (groups.saturating_mul(width)).min(remain);
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < total {
        let end = (off + width).min(total);
        let mut group = [0u8; 8];
        group[..end - off].copy_from_slice(&data[*cur + off..*cur + end]);
        out.push(group[..width].to_vec());
        off += width;
    }
    *cur = (*cur + total).min(data.len());
    out
}

fn unpack_impl(template: &str, data: &[u8]) -> Result<Vec<Value>, TjsThrow> {
    let templ = parse_template(template)?;
    let mut out: Vec<Value> = Vec::new();
    let mut cur: usize = 0;
    let count = templ.len();
    let mut i = 0usize;
    while i < count && cur < data.len() {
        let entry = &templ[i];
        let mut len = entry.len;
        match entry.kind {
            Kind::Ascii | Kind::AsciiSpace => {
                if len < 0 {
                    len = (data.len() - cur) as i64;
                }
                let end = (cur + len.max(0) as usize).min(data.len());
                let mut s = String::new();
                for &b in &data[cur..end] {
                    if b != 0 {
                        s.push(b as char);
                    }
                }
                out.push(Value::string(s));
                cur = (cur + len.max(0) as usize).min(data.len());
            }
            Kind::BitLsb | Kind::BitMsb => {
                let mtol = entry.kind == Kind::BitMsb;
                if len < 0 {
                    len = ((data.len() - cur) * 8) as i64;
                }
                let bitlen = len.max(0) as usize;
                let mut s = String::new();
                let mut pos = 0usize;
                for &byte in &data[cur..] {
                    for bit in 0..8 {
                        if pos >= bitlen {
                            break;
                        }
                        let on = if mtol {
                            byte & (1 << (7 - bit)) != 0
                        } else {
                            byte & (1 << bit) != 0
                        };
                        s.push(if on { '1' } else { '0' });
                        pos += 1;
                    }
                    if pos >= bitlen {
                        break;
                    }
                }
                out.push(Value::string(s));
                cur = (cur + (bitlen + 7) / 8).min(data.len());
            }
            Kind::Char => {
                if len < 0 {
                    len = (data.len() - cur) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 1);
                for g in groups {
                    out.push(Value::Integer(signed_from_le(&g, 1)));
                }
            }
            Kind::UChar => {
                if len < 0 {
                    len = (data.len() - cur) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 1);
                for g in groups {
                    out.push(Value::Integer(unsigned_from_le(&g, 1) as i64));
                }
            }
            Kind::Double => {
                if len < 0 {
                    len = ((data.len() - cur) / 8) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 8);
                for g in groups {
                    let bits = unsigned_from_le(&g, 8);
                    out.push(Value::Real(f64::from_bits(bits)));
                }
            }
            Kind::Float => {
                if len < 0 {
                    len = ((data.len() - cur) / 4) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 4);
                for g in groups {
                    let bits = unsigned_from_le(&g, 4) as u32;
                    out.push(Value::Real(f32::from_bits(bits) as f64));
                }
            }
            Kind::HexLow | Kind::HexHigh => {
                let mtol = entry.kind == Kind::HexHigh;
                if len < 0 {
                    len = ((data.len() - cur) * 2) as i64;
                }
                let nibbles = len.max(0) as usize;
                let bytes_avail = data.len() - cur;
                let bytes_used = ((nibbles + 1) / 2).min(bytes_avail);
                let mut s = String::new();
                let mut pos = if mtol { 1usize } else { 0usize };
                let mut bi = 0usize;
                let mut n = 0usize;
                while n < nibbles && bi < bytes_used {
                    let byte = data[cur + bi];
                    let nib = (byte >> (pos * 4)) & 0x0f;
                    s.push(if nib > 9 {
                        (b'A' + (nib - 10)) as char
                    } else {
                        (b'0' + nib) as char
                    });
                    if mtol {
                        if pos == 0 {
                            pos = 1;
                            bi += 1;
                        } else {
                            pos -= 1;
                        }
                    } else if pos != 0 {
                        pos = 0;
                        bi += 1;
                    } else {
                        pos += 1;
                    }
                    n += 1;
                }
                out.push(Value::string(s));
                cur = (cur + (nibbles + 1) / 2).min(data.len());
            }
            Kind::Int | Kind::Long => {
                if len < 0 {
                    len = ((data.len() - cur) / 4) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 4);
                for g in groups {
                    out.push(Value::Integer(signed_from_le(&g, 4)));
                }
            }
            Kind::UInt | Kind::ULong | Kind::LeLong => {
                if len < 0 {
                    len = ((data.len() - cur) / 4) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 4);
                for g in groups {
                    out.push(Value::Integer(unsigned_from_le(&g, 4) as i64));
                }
            }
            Kind::NetShort => {
                if len < 0 {
                    len = ((data.len() - cur) / 2) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 2);
                for g in groups {
                    out.push(Value::Integer(unsigned_from_be(&g, 2) as i64));
                }
            }
            Kind::NetLong => {
                if len < 0 {
                    len = ((data.len() - cur) / 4) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 4);
                for g in groups {
                    out.push(Value::Integer(unsigned_from_be(&g, 4) as i64));
                }
            }
            Kind::Pointer => return Err(TjsThrow::error("unpack of 'p' is not supported")),
            Kind::PointerFixed => return Err(TjsThrow::error("unpack of 'P' is not supported")),
            Kind::Short => {
                if len < 0 {
                    len = ((data.len() - cur) / 2) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 2);
                for g in groups {
                    out.push(Value::Integer(signed_from_le(&g, 2)));
                }
            }
            Kind::UShort | Kind::LeShort => {
                if len < 0 {
                    len = ((data.len() - cur) / 2) as i64;
                }
                let groups = unpack_groups_le(data, &mut cur, len, 2);
                for g in groups {
                    out.push(Value::Integer(unsigned_from_le(&g, 2) as i64));
                }
            }
            Kind::Uuencode => return Err(TjsThrow::error("uuencode is not supported")),
            Kind::Ber => return Err(TjsThrow::error("BER is not supported")),
            Kind::Null => {
                if len < 0 {
                    len = (data.len() - cur) as i64;
                }
                cur = (cur + len.max(0) as usize).min(data.len());
            }
            Kind::BackUp => {
                if len < 0 {
                    len = cur as i64;
                }
                cur = cur.saturating_sub(len.max(0) as usize);
            }
            Kind::Fill => {
                if len < 0 {
                    len = (data.len() - cur) as i64;
                }
                cur = len.max(0).min(data.len() as i64) as usize;
            }
            Kind::Base64 => {
                out.push(Value::string(encode_base64(&data[cur..])));
                cur = data.len();
            }
        }
        i += 1;
    }
    Ok(out)
}

/// `Array.pack(template)` — returns the packed octet (or void when empty).
pub(crate) fn array_pack(template: &str, items: &[Value]) -> Result<Value, TjsThrow> {
    let bytes = pack_impl(template, items)?;
    if bytes.is_empty() {
        Ok(Value::Void)
    } else {
        Ok(Value::Octet(bytes.into()))
    }
}

/// `octet.unpack(template)` — returns the unpacked TJS array items.
pub(crate) fn octet_unpack(template: &str, data: &[u8]) -> Result<Vec<Value>, TjsThrow> {
    unpack_impl(template, data)
}
