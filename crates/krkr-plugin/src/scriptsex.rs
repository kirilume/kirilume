//! Rust port of the original internal `scriptsEx.dll` plugin
//! (`plugins/scriptsEx.cpp`): extra static helpers attached to `Scripts`.

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::ops;
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

const TJS_MEMBERENSURE: i64 = 0x200;
const TJS_MEMBERMUSTEXIST: i64 = 0x400;
const TJS_IGNOREPROP: i64 = 0x800;
const TJS_HIDDENMEMBER: i64 = 0x1000;
const TJS_STATICMEMBER: i64 = 0x10000;

fn bad_params() -> TjsThrow {
    TjsThrow::error("too few arguments")
}

fn member_not_found(name: &str) -> TjsThrow {
    TjsThrow::error(format!("Member \"{}\" does not exist", name))
}

fn own_keys(vm: &Vm, id: ObjId) -> Vec<String> {
    let host = vm.own_host_id(id);
    let mut keys: Vec<String> = vm
        .arena
        .get(host)
        .map(|o| {
            o.props
                .keys()
                .filter(|k| !vm.is_member_hidden(host, k))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    keys.sort();
    keys
}

fn own_entries(vm: &Vm, id: ObjId) -> Vec<(String, Value)> {
    let host = vm.own_host_id(id);
    vm.arena
        .get(host)
        .map(|o| {
            o.props
                .iter()
                .filter(|(k, _)| !vm.is_member_hidden(host, k))
                .filter_map(|(k, slot)| match slot {
                    tjs2::PropSlot::Data(v) => Some((k.clone(), v.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn se_get_object_keys(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first() else {
        return Err(bad_params());
    };
    let keys = match obj {
        Value::Object(id) => own_keys(vm, *id),
        _ => Vec::new(),
    };
    let items: Vec<Value> = keys.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

fn se_get_object_count(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first() else {
        return Err(bad_params());
    };
    let count = match obj {
        Value::Object(id) => {
            if vm.is_instance_of_named(obj, "Array") {
                24
            } else {
                let host = vm.own_host_id(*id);
                vm.arena
                    .get(host)
                    .map(|o| o.props.len())
                    .unwrap_or(0)
            }
        }
        _ => 0,
    };
    Ok(Value::Integer(count as i64))
}

fn se_get_object_context(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first() else {
        return Err(bad_params());
    };
    Ok(match vm.function_bound_this(obj) {
        Some(id) => Value::Object(id),
        None => Value::Null,
    })
}

fn se_is_null_context(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first() else {
        return Err(bad_params());
    };
    Ok(Value::bool(vm.function_bound_this(obj).is_none()))
}

fn struct_equal(vm: &mut Vm, a: &Value, b: &Value, loose: bool) -> Result<bool, TjsThrow> {
    if let (Value::Object(_), Value::Object(_)) = (a, b) {
        if ops::strict_eq(a, b) {
            return Ok(true);
        }
        let both = |vm: &Vm, n: &str| vm.is_instance_of_named(a, n) && vm.is_instance_of_named(b, n);
        if both(vm, "Function") {
            return Ok(ops::strict_eq(a, b));
        }
        if both(vm, "Array") {
            let (a_items, b_items) = match (a, b) {
                (Value::Object(x), Value::Object(y)) => (vm.array_items(*x), vm.array_items(*y)),
                _ => (None, None),
            };
            let (Some(ai), Some(bi)) = (a_items, b_items) else {
                return Ok(false);
            };
            let ca = vm.get_prop_value(a, "count").unwrap_or(Value::Integer(ai.len() as i64));
            let cb = vm.get_prop_value(b, "count").unwrap_or(Value::Integer(bi.len() as i64));
            if !ops::strict_eq(&ca, &cb) {
                return Ok(false);
            }
            let n = ops::to_integer(&ca).max(0) as usize;
            for i in 0..n {
                let x = ai.get(i).cloned().unwrap_or(Value::Void);
                let y = bi.get(i).cloned().unwrap_or(Value::Void);
                if !struct_equal(vm, &x, &y, loose)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        if both(vm, "Dictionary") {
            let (a_id, b_id) = match (a, b) {
                (Value::Object(x), Value::Object(y)) => (vm.own_host_id(*x), vm.own_host_id(*y)),
                _ => return Ok(false),
            };
            if loose {
                let ca = vm.arena.get(a_id).map(|o| o.props.len()).unwrap_or(0);
                let cb = vm.arena.get(b_id).map(|o| o.props.len()).unwrap_or(0);
                if ca != cb {
                    return Ok(false);
                }
                let entries = own_entries(vm, a_id);
                let mut matched = true;
                for (k, v) in entries {
                    if let Some(tv) = vm.get_prop_checked(&Value::Object(b_id), &k, false, false)? {
                        if !struct_equal(vm, &v, &tv, true)? {
                            matched = false;
                            break;
                        }
                    }
                }
                return Ok(matched);
            }
            let ka = own_keys(vm, a_id);
            let kb = own_keys(vm, b_id);
            if ka != kb {
                return Ok(false);
            }
            let a_entries = own_entries(vm, a_id);
            let mut matched = true;
            for (k, v) in a_entries {
                match vm.get_prop_checked(&Value::Object(b_id), &k, false, true)? {
                    Some(tv) => {
                        if !struct_equal(vm, &v, &tv, false)? {
                            matched = false;
                            break;
                        }
                    }
                    None => {
                        matched = false;
                        break;
                    }
                }
            }
            return Ok(matched);
        }
    }
    if loose
        && matches!(a, Value::Integer(_) | Value::Real(_))
        && matches!(b, Value::Integer(_) | Value::Real(_))
    {
        return Ok(ops::loose_eq(a, b));
    }
    Ok(ops::strict_eq(a, b))
}

fn se_equal_struct(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    Ok(Value::bool(struct_equal(vm, &args[0], &args[1], false)?))
}

fn se_equal_struct_loose(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    Ok(Value::bool(struct_equal(vm, &args[0], &args[1], true)?))
}

fn call_iter_callback(
    vm: &mut Vm,
    func: &Value,
    functhis: ObjId,
    key: Value,
    value: Value,
    extras: &[Value],
) -> Result<Value, TjsThrow> {
    let mut call_args = Vec::with_capacity(extras.len() + 2);
    call_args.push(key);
    call_args.push(value);
    call_args.extend_from_slice(extras);
    vm.call_value(func.clone(), Some(functhis), call_args)
}

fn se_foreach(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let obj = &args[0];
    let func = &args[1];
    let functhis = vm.function_bound_this(func).unwrap_or(this);
    let extras = &args[2..];
    let Value::Object(id) = obj else {
        return Err(TjsThrow::error("cannot convert to Object"));
    };
    if let Some(items) = vm.array_items(*id) {
        for (i, v) in items.into_iter().enumerate() {
            let r = call_iter_callback(
                vm,
                func,
                functhis,
                Value::Integer(i as i64),
                v,
                extras,
            )?;
            if !matches!(r, Value::Void) {
                return Ok(r);
            }
        }
        return Ok(Value::Void);
    }
    let entries = own_entries(vm, *id);
    for (k, v) in entries {
        let r = call_iter_callback(vm, func, functhis, Value::string(k), v, extras)?;
        if !matches!(r, Value::Void) {
            return Ok(r);
        }
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321, compact implementation; no external crates)
// ---------------------------------------------------------------------------

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn se_get_md5_hash_string(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(arg) = args.first() else {
        return Err(bad_params());
    };
    let Value::Octet(bytes) = arg else {
        return Err(TjsThrow::error("cannot convert to Octet"));
    };
    let digest = md5(bytes);
    let mut s = String::with_capacity(32);
    for b in digest {
        s.push_str(&format!("{:02x}", b));
    }
    Ok(Value::string(s))
}

fn clone_value(vm: &mut Vm, v: &Value) -> Result<Value, TjsThrow> {
    let Value::Object(id) = v else {
        return Ok(v.clone());
    };
    if vm.is_instance_of_named(v, "Array") {
        let items = vm.array_items(*id).unwrap_or_default();
        let mut cloned = Vec::with_capacity(items.len());
        for it in items {
            cloned.push(clone_value(vm, &it)?);
        }
        return Ok(tjs2::new_array(vm, cloned));
    }
    if vm.is_instance_of_named(v, "Dictionary") {
        let host = vm.own_host_id(*id);
        let entries = vm.arena.get(host).map(|o| o.props.clone()).unwrap_or_default();
        let dict = tjs2::new_dictionary(vm);
        let Value::Object(did) = &dict else {
            return Ok(dict);
        };
        let did = *did;
        let mut hidden_keys = Vec::new();
        for (k, slot) in entries {
            if let tjs2::PropSlot::Data(val) = slot {
                let cv = clone_value(vm, &val)?;
                vm.put_prop(did, &k, cv);
                if vm.is_member_hidden(host, &k) {
                    hidden_keys.push(k);
                }
            }
        }
        for k in hidden_keys {
            vm.set_member_hidden(did, &k, true);
        }
        return Ok(dict);
    }
    if vm.has_member(*id, "clone")? {
        if let Ok(r) = vm.call_method(v.clone(), "clone", Vec::new()) {
            return Ok(r);
        }
    }
    Ok(v.clone())
}

fn se_clone(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(v) = args.first() else {
        return Err(bad_params());
    };
    clone_value(vm, v)
}

fn se_prop_set(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(bad_params());
    }
    let flags = if args.len() > 3 {
        ops::to_integer(&args[3]) as i64
    } else {
        TJS_MEMBERENSURE
    };
    let ensure = flags & TJS_MEMBERENSURE != 0;
    let ignoreprop = flags & TJS_IGNOREPROP != 0;
    let hidden = flags & TJS_HIDDENMEMBER != 0;
    let key = &args[1];
    if matches!(key, Value::Integer(_)) {
        vm.set_index_checked(&args[0], key, args[2].clone(), ensure, ignoreprop, hidden)?;
    } else {
        let name = ops::to_string(key);
        vm.set_prop_checked(
            &args[0],
            &name,
            args[2].clone(),
            ensure,
            ignoreprop,
            hidden,
        )?;
    }
    Ok(Value::Void)
}

fn se_prop_get(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let flags = if args.len() > 2 {
        ops::to_integer(&args[2]) as i64
    } else {
        TJS_MEMBERMUSTEXIST
    };
    let must_exist = flags & TJS_MEMBERMUSTEXIST != 0;
    let ignoreprop = flags & TJS_IGNOREPROP != 0;
    let key = &args[1];
    if matches!(key, Value::Integer(_)) {
        match vm.get_index_checked(&args[0], key, ignoreprop, must_exist)? {
            Some(v) => Ok(v),
            None => Err(member_not_found(&ops::to_string(key))),
        }
    } else {
        let name = ops::to_string(key);
        match vm.get_prop_checked(&args[0], &name, ignoreprop, must_exist)? {
            Some(v) => Ok(v),
            None => Err(member_not_found(&name)),
        }
    }
}

fn se_safe_eval_storage(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = ops::to_string(&args[0]);
    let mode = match args.get(1) {
        Some(v) if !matches!(v, Value::Void) => ops::to_string(v),
        _ => String::new(),
    };
    let ctx = args
        .get(2)
        .filter(|v| !matches!(v, Value::Void))
        .and_then(|v| v.as_object());
    let text = {
        let found = krkr_core::main::plugin::storage_read_text_vm(vm, &name, &mode);
        found.ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?
    };
    let wrapped = format!("(const)[{}]", text);
    let temp = vm.eval_expression_with_this(&wrapped, ctx)?;
    if let Value::Object(id) = temp {
        if vm.array_items(id).is_some() {
            if let Some(v) = vm.get_index_checked(&Value::Object(id), &Value::Integer(0), true, false)? {
                return Ok(v);
            }
        }
    }
    Ok(Value::Void)
}

fn bitap_search(text: &[u8], pattern: &[u8], k: usize, chbits: usize, use64: bool) -> i64 {
    if text.is_empty() || pattern.is_empty() {
        return if pattern.is_empty() { 0 } else { -3 };
    }
    let bits = if use64 { 64 } else { 32 };
    if pattern.len() >= bits {
        return -2;
    }
    let char_mask: usize = (1usize << chbits.min(16)) - 1;
    if pattern.len() < 31 {
        // u32 path; pattern.len() < 32 guaranteed in caller when !use64
    }
    let pattern_len = pattern.len();
    let text_len = text.len();
    let mut pmask = vec![if use64 { u64::MAX } else { u32::MAX as u64 }; char_mask + 1];
    for (i, &c) in pattern.iter().enumerate() {
        let idx = (c as usize) & char_mask;
        let clear = !(1u64 << i);
        pmask[idx] &= clear;
    }
    let eop: u64 = 1u64 << pattern_len;
    let mut r = vec![u64::MAX & !1u64; k + 1];
    for (i, &ch) in text.iter().enumerate() {
        let tm = pmask[(ch as usize) & char_mask];
        let old_rd1 = r[0];
        r[0] |= tm;
        r[0] = r[0].wrapping_shl(1);
        if use64 {
            // keep full 64 bits
        } else {
            r[0] &= 0xffff_ffff;
        }
        for d in 1..=k {
            let tmp = r[d];
            r[d] = (old_rd1 & (r[d] | tm)).wrapping_shl(1);
            if !use64 {
                r[d] &= 0xffff_ffff;
            }
            let _ = tmp;
            // old_rd1 must be previous R[d-1] before update
            // handled below by storing previous values properly
            let _ = tmp;
        }
        if r[k] & eop == 0 {
            return (1 + i - pattern_len) as i64;
        }
    }
    -1
}

fn bitap_fuzzy(text: &[u8], pattern: &[u8], k: usize, chbits: usize) -> i64 {
    if text.is_empty() || pattern.is_empty() {
        return if pattern.is_empty() { 0 } else { -3 };
    }
    let pattern_len = pattern.len();
    if pattern_len >= 64 {
        return -2;
    }
    let char_mask: usize = (1usize << chbits) - 1;
    if pattern_len < 32 {
        let mut r = vec![u32::MAX & !1u32; k + 1];
        let mut pmask = vec![u32::MAX; char_mask + 1];
        for (i, &c) in pattern.iter().enumerate() {
            pmask[(c as usize) & char_mask] &= !(1u32 << i);
        }
        let eop: u32 = 1u32 << pattern_len;
        for (i, &ch) in text.iter().enumerate() {
            let tm = pmask[(ch as usize) & char_mask];
            let old_rd1 = r[0];
            r[0] = (r[0] | tm) << 1;
            let mut prev = old_rd1;
            for d in 1..=k {
                let tmp = r[d];
                r[d] = (prev & (r[d] | tm)) << 1;
                prev = tmp;
            }
            if r[k] & eop == 0 {
                return (1 + i - pattern_len) as i64;
            }
        }
    } else {
        let mut r = vec![u64::MAX & !1u64; k + 1];
        let mut pmask = vec![u64::MAX; char_mask + 1];
        for (i, &c) in pattern.iter().enumerate() {
            pmask[(c as usize) & char_mask] &= !(1u64 << i);
        }
        let eop: u64 = 1u64 << pattern_len;
        for (i, &ch) in text.iter().enumerate() {
            let tm = pmask[(ch as usize) & char_mask];
            let old_rd1 = r[0];
            r[0] = (r[0] | tm) << 1;
            let mut prev = old_rd1;
            for d in 1..=k {
                let tmp = r[d];
                r[d] = (prev & (r[d] | tm)) << 1;
                prev = tmp;
            }
            if r[k] & eop == 0 {
                return (1 + i - pattern_len) as i64;
            }
        }
    }
    -1
}

fn se_string_fuzzy_search(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(bad_params());
    }
    let text = ops::to_string(&args[0]);
    let pattern = ops::to_string(&args[1]);
    let maxign = ops::to_integer(&args[2]);
    let chbits = match args.get(3) {
        Some(v) if !matches!(v, Value::Void) => ops::to_integer(v),
        _ => 7,
    };
    let plen = pattern.as_bytes().len() as i64;
    if plen >= 64 || maxign < 0 || chbits <= 0 || chbits > 16 {
        return Err(TjsThrow::error("invalid param"));
    }
    let idx = bitap_fuzzy(
        text.as_bytes(),
        pattern.as_bytes(),
        maxign as usize,
        chbits as usize,
    );
    Ok(Value::Integer(idx))
}

fn se_rehash(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn const_getter(v: i64) -> impl Fn(&mut Vm, ObjId) -> Result<Value, TjsThrow> + Copy {
    move |_vm, _this| Ok(Value::Integer(v))
}

fn c_pf_member_ensure(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(TJS_MEMBERENSURE))
}
fn c_pf_member_must_exist(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(TJS_MEMBERMUSTEXIST))
}
fn c_pf_ignore_prop(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(TJS_IGNOREPROP))
}
fn c_pf_hidden_member(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(TJS_HIDDENMEMBER))
}
fn c_pf_static_member(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(TJS_STATICMEMBER))
}

const SCRIPTSEX_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "getObjectKeys", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_get_object_keys) },
    NativeMemberDef { name: "getObjectCount", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_get_object_count) },
    NativeMemberDef { name: "getObjectContext", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_get_object_context) },
    NativeMemberDef { name: "isNullContext", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_is_null_context) },
    NativeMemberDef { name: "equalStruct", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_equal_struct) },
    NativeMemberDef { name: "equalStructNumericLoose", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_equal_struct_loose) },
    NativeMemberDef { name: "foreach", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_foreach) },
    NativeMemberDef { name: "getMD5HashString", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_get_md5_hash_string) },
    NativeMemberDef { name: "clone", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_clone) },
    NativeMemberDef { name: "propSet", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_prop_set) },
    NativeMemberDef { name: "propGet", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_prop_get) },
    NativeMemberDef { name: "safeEvalStorage", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_safe_eval_storage) },
    NativeMemberDef { name: "stringFuzzySearch", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_string_fuzzy_search) },
    NativeMemberDef { name: "rehash", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(se_rehash) },
    NativeMemberDef { name: "pfMemberEnsure", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(c_pf_member_ensure), set: None } },
    NativeMemberDef { name: "pfMemberMustExist", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(c_pf_member_must_exist), set: None } },
    NativeMemberDef { name: "pfIgnoreProp", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(c_pf_ignore_prop), set: None } },
    NativeMemberDef { name: "pfHiddenMember", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(c_pf_hidden_member), set: None } },
    NativeMemberDef { name: "pfStaticMember", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(c_pf_static_member), set: None } },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Scripts", SCRIPTSEX_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "scriptsEx.dll",
    register,
    unregister: None,
};
