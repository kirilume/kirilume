//! Rust port of the reference `PackinOne.dll` compatibility plugin
//! (`engine/krkr/src/plugins/PackinOne.cpp`): `Scripts.loadDataPack` /
//! `saveDataPack` / digest / thumbnail helpers, `Storages.saveOctet` /
//! `loadOctet`, and the `SliceLayer.SliceLoader` stand-in used by PSD layer
//! scripts. Also registers the tiny `layerExRaster.dll` Layer.copyRaster
//! method (loaded by PackinOne in the reference engine).

use std::rc::Rc;

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    native_class, MemberFlags, NativeMemberDef, NativeMemberKind, NativeMethodFn, NativeState,
    ObjId, TjsThrow, Value, Vm,
};

// ---------------------------------------------------------------------------
// PBD container decoding (TJS/ns0, TJS/4s0) and encoding (TJS/ns0)
// ---------------------------------------------------------------------------

struct Reader<'a> {
    p: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(p: &'a [u8]) -> Self {
        Reader { p, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ()> {
        if self.pos + n > self.p.len() {
            return Err(());
        }
        let r = &self.p[self.pos..self.pos + n];
        self.pos += n;
        Ok(r)
    }

    fn u8(&mut self) -> Result<u8, ()> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ()> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ()> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ()> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

fn rotl32(x: u32, r: u32) -> u32 {
    x.rotate_left(r)
}

fn rotr32(x: u32, r: u32) -> u32 {
    x.rotate_right(r)
}

fn lz4_decompress_block(
    src: &[u8],
    out: &mut Vec<u8>,
    dict: &[u8],
) -> bool {
    let mut sp = 0usize;
    let out_base = out.len();
    while sp < src.len() {
        let token = src[sp];
        sp += 1;
        let mut lit = (token >> 4) as usize;
        if lit == 15 {
            loop {
                if sp >= src.len() {
                    return false;
                }
                let x = src[sp];
                sp += 1;
                lit += x as usize;
                if x != 255 {
                    break;
                }
            }
        }
        if sp + lit > src.len() {
            return false;
        }
        out.extend_from_slice(&src[sp..sp + lit]);
        sp += lit;
        if sp >= src.len() {
            break;
        }
        if sp + 2 > src.len() {
            return false;
        }
        let offset = (src[sp] as usize) | ((src[sp + 1] as usize) << 8);
        sp += 2;
        if offset == 0 {
            return false;
        }
        let mut mlen = (token & 0x0f) as usize + 4;
        if (token & 0x0f) == 15 {
            loop {
                if sp >= src.len() {
                    return false;
                }
                let x = src[sp];
                sp += 1;
                mlen += x as usize;
                if x != 255 {
                    break;
                }
            }
        }
        for _ in 0..mlen {
            let cur = out.len();
            if offset > cur {
                return false;
            }
            let from = cur - offset;
            let b = if from >= out_base {
                out[from]
            } else {
                let idx = dict.len() as isize - (out_base - from) as isize;
                if idx < 0 || idx as usize >= dict.len() {
                    return false;
                }
                dict[idx as usize]
            };
            out.push(b);
        }
    }
    true
}

fn xxh32(data: &[u8], seed: u32) -> u32 {
    const P1: u32 = 2654435761;
    const P2: u32 = 2246822519;
    const P3: u32 = 3266489917;
    const P4: u32 = 668265263;
    const P5: u32 = 374761393;
    let mut p = 0usize;
    let end = data.len();
    let mut h: u32;
    if data.len() >= 16 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        let limit = end - 16;
        while p <= limit {
            let rd = |q: usize| -> u32 {
                u32::from_le_bytes([data[q], data[q + 1], data[q + 2], data[q + 3]])
            };
            v1 = rotl32(v1.wrapping_add(rd(p).wrapping_mul(P2)), 13).wrapping_mul(P1);
            p += 4;
            v2 = rotl32(v2.wrapping_add(rd(p).wrapping_mul(P2)), 13).wrapping_mul(P1);
            p += 4;
            v3 = rotl32(v3.wrapping_add(rd(p).wrapping_mul(P2)), 13).wrapping_mul(P1);
            p += 4;
            v4 = rotl32(v4.wrapping_add(rd(p).wrapping_mul(P2)), 13).wrapping_mul(P1);
            p += 4;
        }
        h = rotl32(v1, 1)
            .wrapping_add(rotl32(v2, 7))
            .wrapping_add(rotl32(v3, 12))
            .wrapping_add(rotl32(v4, 18));
    } else {
        h = seed.wrapping_add(P5);
    }
    h = h.wrapping_add(data.len() as u32);
    while p + 4 <= end {
        let w = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
        h = h.wrapping_add(w.wrapping_mul(P3));
        h = rotl32(h, 17).wrapping_mul(P4);
        p += 4;
    }
    while p < end {
        h = h.wrapping_add((data[p] as u32).wrapping_mul(P5));
        h = rotl32(h, 11).wrapping_mul(P1);
        p += 1;
    }
    h ^= h >> 15;
    h = h.wrapping_mul(P2);
    h ^= h >> 13;
    h = h.wrapping_mul(P3);
    h ^= h >> 16;
    h
}

const B2S_IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB,
    0x5BE0CD19,
];
const B2S_SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

fn b2s_compress(h: &mut [u32; 8], block: &[u8; 64], t: u64, last: bool) {
    let mut m = [0u32; 16];
    for i in 0..16 {
        m[i] = u32::from_le_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    let mut v = [0u32; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&B2S_IV);
    v[12] ^= t as u32;
    v[13] ^= (t >> 32) as u32;
    if last {
        v[14] = !v[14];
    }
    fn g(v: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
        v[d] = rotr32(v[d] ^ v[a], 16);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = rotr32(v[b] ^ v[c], 12);
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
        v[d] = rotr32(v[d] ^ v[a], 8);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = rotr32(v[b] ^ v[c], 7);
    }
    for r in 0..10 {
        let s = &B2S_SIGMA[r];
        g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
        g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
        g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
        g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
        g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
        g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
        g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[8 + i];
    }
}

fn blake2s_keyed(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut h = B2S_IV;
    h[0] ^= 0x01010000u32 ^ ((key.len() as u32) << 8) ^ 32u32;
    let mut block = [0u8; 64];
    let mut t: u64 = 0;
    let mut off = 0usize;
    let mut out = [0u8; 32];
    if !key.is_empty() {
        block[..key.len()].copy_from_slice(key);
        if data.is_empty() {
            b2s_compress(&mut h, &block, 64, true);
            for i in 0..8 {
                out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_le_bytes());
            }
            return out;
        }
        b2s_compress(&mut h, &block, 64, false);
        t = 64;
    }
    while data.len() - off > 64 {
        block.copy_from_slice(&data[off..off + 64]);
        off += 64;
        t += 64;
        b2s_compress(&mut h, &block, t, false);
    }
    block = [0u8; 64];
    let rem = data.len() - off;
    block[..rem].copy_from_slice(&data[off..]);
    t += rem as u64;
    b2s_compress(&mut h, &block, t, true);
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_le_bytes());
    }
    out
}

fn chacha_block(key: &[u8; 32], counter: u64, nonce_lo: u32, nonce_hi: u32, rounds: u32, out: &mut [u8; 64]) {
    let constants = b"expand 32-byte k";
    let mut st = [0u32; 16];
    for i in 0..4 {
        st[i] = u32::from_le_bytes([
            constants[i * 4],
            constants[i * 4 + 1],
            constants[i * 4 + 2],
            constants[i * 4 + 3],
        ]);
    }
    for i in 0..8 {
        st[4 + i] = u32::from_le_bytes([
            key[i * 4],
            key[i * 4 + 1],
            key[i * 4 + 2],
            key[i * 4 + 3],
        ]);
    }
    st[12] = counter as u32;
    st[13] = (counter >> 32) as u32;
    st[14] = nonce_lo;
    st[15] = nonce_hi;
    let mut x = st;
    fn qr(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        x[a] = x[a].wrapping_add(x[b]);
        x[d] ^= x[a];
        x[d] = rotl32(x[d], 16);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] ^= x[c];
        x[b] = rotl32(x[b], 12);
        x[a] = x[a].wrapping_add(x[b]);
        x[d] ^= x[a];
        x[d] = rotl32(x[d], 8);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] ^= x[c];
        x[b] = rotl32(x[b], 7);
    }
    for _ in 0..rounds / 2 {
        qr(&mut x, 0, 4, 8, 12);
        qr(&mut x, 1, 5, 9, 13);
        qr(&mut x, 2, 6, 10, 14);
        qr(&mut x, 3, 7, 11, 15);
        qr(&mut x, 0, 5, 10, 15);
        qr(&mut x, 1, 6, 11, 12);
        qr(&mut x, 2, 7, 8, 13);
        qr(&mut x, 3, 4, 9, 14);
    }
    for i in 0..16 {
        let v = x[i].wrapping_add(st[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn xorshift32(mut x: u32, fallback: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    if x != 0 {
        x
    } else {
        fallback
    }
}

fn expand_stream_block(base: &[u8; 64], blocks: usize, fallback: u32, out: &mut Vec<u8>) {
    if blocks <= 1 {
        out.extend_from_slice(base);
        return;
    }
    let mut words: Vec<u32> = Vec::with_capacity(blocks * 16);
    for i in 0..16 {
        words.push(u32::from_le_bytes([
            base[i * 4],
            base[i * 4 + 1],
            base[i * 4 + 2],
            base[i * 4 + 3],
        ]));
    }
    let mut src_i = 0usize;
    let extra_groups = blocks * 4 - 4;
    for _ in 0..extra_groups {
        for _ in 0..4 {
            let source = words[src_i];
            src_i += 1;
            words.push(xorshift32(source, fallback));
        }
    }
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
}

fn crypt_4s0(data: &mut [u8], seed: u32, crypt: u16, iv: &[u8]) -> bool {
    let (rounds, expand): (u32, usize) = match crypt {
        0 => return true,
        1 => (8, 0x10),
        2 => (12, 8),
        3 => (20, 4),
        4 => (8, 1),
        5 => (12, 1),
        6 => (20, 1),
        _ => return false,
    };
    let seed_bytes = seed.to_le_bytes();
    let key = blake2s_keyed(&seed_bytes, iv);
    let nonce_lo = xxh32(iv, seed);
    let nonce_hi = seed;
    let mut fallback = nonce_hi ^ nonce_lo;
    if fallback == 0 {
        fallback = seed;
    }
    if fallback == 0 {
        fallback = 0xffff_ffff;
    }
    let mut offset = 0usize;
    let mut counter = 0u64;
    let mut base = [0u8; 64];
    let mut stream: Vec<u8> = Vec::new();
    while offset < data.len() {
        chacha_block(&key, counter, nonce_lo, nonce_hi, rounds, &mut base);
        counter += 1;
        stream.clear();
        expand_stream_block(&base, expand, fallback, &mut stream);
        let take = stream.len().min(data.len() - offset);
        for i in 0..take {
            data[offset + i] ^= stream[i];
        }
        offset += take;
    }
    true
}

fn decompress_frames(input: &[u8]) -> Result<Vec<u8>, ()> {
    let mut out: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    while pos < input.len() {
        if input.len() - pos < 2 {
            return Err(());
        }
        let size = (input[pos] as usize) | ((input[pos + 1] as usize) << 8);
        pos += 2;
        if size == 0 {
            return Ok(out);
        }
        if pos + size > input.len() {
            return Err(());
        }
        let dict_start = out.len().saturating_sub(65536);
        let dict = out[dict_start..].to_vec();
        let before = out.len();
        if !lz4_decompress_block(&input[pos..pos + size], &mut out, &dict) {
            return Err(());
        }
        if out.len() == before || out.len() - before > 65536 {
            return Err(());
        }
        pos += size;
    }
    Ok(out)
}

fn read_string(r: &mut Reader<'_>) -> Result<String, ()> {
    let units = r.u32()? as usize;
    if units > 16 * 1024 * 1024 {
        return Err(());
    }
    let bytes = r.take(units * 2)?;
    let mut u16s = Vec::with_capacity(units);
    for c in bytes.chunks_exact(2) {
        u16s.push(u16::from_le_bytes([c[0], c[1]]));
    }
    Ok(String::from_utf16_lossy(&u16s))
}

fn parse_value(r: &mut Reader<'_>, vm: &mut Vm, depth: u32) -> Result<Value, ()> {
    if depth > 256 {
        return Err(());
    }
    let ty = r.u8()?;
    let _check = r.u8()?;
    match ty {
        0 => Ok(Value::Void),
        2 => Ok(Value::string(read_string(r)?)),
        3 => {
            let count = r.u32()? as usize;
            if count > 16 * 1024 * 1024 {
                return Err(());
            }
            let bytes = r.take(count)?;
            let items: Vec<Value> = bytes.iter().map(|b| Value::Integer(*b as i64)).collect();
            Ok(tjs2::new_array(vm, items))
        }
        4 => Ok(Value::Integer(r.u64()? as i64)),
        5 => Ok(Value::Real(f64::from_bits(r.u64()?))),
        0x81 => {
            let count = r.u32()? as usize;
            if count > 1_000_000 {
                return Err(());
            }
            let mut items = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                items.push(parse_value(r, vm, depth + 1)?);
            }
            Ok(tjs2::new_array(vm, items))
        }
        0xc1 => {
            let count = r.u32()? as usize;
            if count > 1_000_000 {
                return Err(());
            }
            let dict = tjs2::new_dictionary(vm);
            for _ in 0..count {
                let k = read_string(r)?;
                let v = parse_value(r, vm, depth + 1)?;
                vm.set_prop_value(&dict, &k, v).map_err(|_| ())?;
            }
            Ok(dict)
        }
        _ => Err(()),
    }
}

fn find_pack_start(raw: &[u8]) -> usize {
    if raw.len() < 8 {
        return 0;
    }
    let is_bmp = raw[0] == b'B' && raw[1] == b'M';
    let is_png = &raw[..8] == b"\x89PNG\r\n\x1a\n";
    let is_jpg = raw[0] == 0xFF && raw[1] == 0xD8 && raw[2] == 0xFF;
    if !is_bmp && !is_png && !is_jpg {
        return 0;
    }
    let is_magic = |p: usize| -> bool {
        p + 8 <= raw.len() && (&raw[p..p + 8] == b"TJS/ns0\0" || &raw[p..p + 8] == b"TJS/4s0\0")
    };
    if is_bmp && raw.len() >= 30 {
        let data_off = u32::from_le_bytes([raw[10], raw[11], raw[12], raw[13]]) as usize;
        let w = i32::from_le_bytes([raw[18], raw[19], raw[20], raw[21]]);
        let h = i32::from_le_bytes([raw[22], raw[23], raw[24], raw[25]]);
        let bpp = u16::from_le_bytes([raw[28], raw[29]]) as u32;
        let mut pixel_end = 54usize;
        if w > 0 && h != 0 && bpp > 0 {
            let row = (((w as usize) * (bpp as usize) + 31) / 32) * 4;
            let abs_h = h.unsigned_abs() as usize;
            if row <= raw.len() && abs_h <= raw.len() / row {
                pixel_end = data_off + row * abs_h;
            }
        }
        if is_magic(pixel_end) {
            return pixel_end;
        }
        let mut p = pixel_end;
        while p + 8 <= raw.len() && p < pixel_end + 64 {
            if is_magic(p) {
                return p;
            }
            p += 1;
        }
    }
    let mut p = 0usize;
    while p + 8 <= raw.len() {
        if is_magic(p) {
            return p;
        }
        p += 1;
    }
    raw.len()
}

fn load_binary_pack_file(vm: &mut Vm, file: &str) -> Option<Value> {
    let raw = krkr_core::main::plugin::storage_read_vm(vm, file)?;
    let start = find_pack_start(&raw);
    if start >= raw.len() || raw.len() - start < 16 {
        return None;
    }
    let base = &raw[start..];
    if tjs2::is_binary_serialized(base) {
        return tjs2::load_binary_value(vm, base).ok();
    }
    let is4s0 = &base[..8] == b"TJS/4s0\0";
    let isns0 = &base[..8] == b"TJS/ns0\0";
    if !is4s0 && !isns0 {
        return None;
    }
    let seed = u32::from_le_bytes([base[8], base[9], base[10], base[11]]);
    let crypt = u16::from_le_bytes([base[12], base[13]]);
    let iv_len = u16::from_le_bytes([base[14], base[15]]) as usize;
    let body: Vec<u8> = if isns0 {
        base[16..].to_vec()
    } else {
        let iv_end = 16 + iv_len;
        if iv_end > base.len() {
            return None;
        }
        let iv = &base[16..iv_end];
        let mut framed = base[iv_end..].to_vec();
        if !crypt_4s0(&mut framed, seed, crypt, iv) {
            return None;
        }
        decompress_frames(&framed).ok()?
    };
    let mut r = Reader::new(&body);
    let root = parse_value(&mut r, vm, 0).ok()?;
    if root.is_void() {
        None
    } else {
        Some(root)
    }
}

fn load_data_pack_value(vm: &mut Vm, name: &str) -> Value {
    // 1) uipsd/<name>.js script pack (sets global.mmyPack)
    {
        let js = format!("uipsd/{}.js", name);
        let exists = krkr_core::main::plugin::storage_exists_vm(vm, &js);
        if exists {
            let text = krkr_core::main::plugin::storage_read_text_vm(vm, &js, "");
            if let Some(text) = text {
                vm.put_global("mmyPack", Value::Void);
                let _ = vm.eval_source(&text);
                let pack = vm.get_global("mmyPack");
                if !pack.is_void() {
                    return pack;
                }
            }
        }
    }
    // 2) binary pack: <name> then <name>.pbd
    if let Some(v) = load_binary_pack_file(vm, name) {
        return v;
    }
    if !name.to_ascii_lowercase().ends_with(".pbd") {
        if let Some(v) = load_binary_pack_file(vm, &format!("{}.pbd", name)) {
            return v;
        }
    }
    Value::Void
}

// ---------------------------------------------------------------------------
// PBD serialization (saveDataPack)
// ---------------------------------------------------------------------------

fn write_string(out: &mut Vec<u8>, s: &str) {
    let u: Vec<u16> = s.encode_utf16().collect();
    out.extend_from_slice(&(u.len() as u32).to_le_bytes());
    for c in u {
        out.extend_from_slice(&c.to_le_bytes());
    }
}

fn serialize_value(vm: &mut Vm, v: &Value, out: &mut Vec<u8>, depth: u32) -> bool {
    if depth > 256 {
        return false;
    }
    match v {
        Value::Void | Value::Null => {
            out.push(0);
            out.push(0);
            true
        }
        Value::Integer(i) => {
            out.push(4);
            out.push(0);
            out.extend_from_slice(&(*i as u64).to_le_bytes());
            true
        }
        Value::Real(r) => {
            out.push(5);
            out.push(0);
            out.extend_from_slice(&r.to_bits().to_le_bytes());
            true
        }
        Value::String(s) => {
            out.push(2);
            out.push(0);
            write_string(out, s);
            true
        }
        Value::Object(id) => {
            if let Some(items) = vm.array_items(*id) {
                if items.len() > 1_000_000 {
                    return false;
                }
                out.push(0x81);
                out.push(0);
                out.extend_from_slice(&(items.len() as u32).to_le_bytes());
                for it in items {
                    if !serialize_value(vm, &it, out, depth + 1) {
                        return false;
                    }
                }
                return true;
            }
            let entries: Vec<(String, Value)> = match vm.arena.get(*id) {
                Some(o) => o
                    .props
                    .iter()
                    .filter_map(|(k, slot)| match slot {
                        tjs2::PropSlot::Data(v) => Some((k.clone(), v.clone())),
                        _ => None,
                    })
                    .collect(),
                None => return false,
            };
            if entries.len() > 1_000_000 {
                return false;
            }
            out.push(0xc1);
            out.push(0);
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for (k, val) in entries {
                write_string(out, &k);
                if !serialize_value(vm, &val, out, depth + 1) {
                    return false;
                }
            }
            true
        }
        Value::Octet(bytes) => {
            // Not part of the reference writer; store as a byte array.
            out.push(3);
            out.push(0);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
            true
        }
    }
}

// ---------------------------------------------------------------------------
// Native member implementations
// ---------------------------------------------------------------------------

fn arg_str(args: &[Value], i: usize) -> String {
    match args.get(i) {
        Some(Value::String(s)) => s.to_string(),
        Some(other) => tjs2::ops::to_string(other),
        None => String::new(),
    }
}

fn scripts_load_data_pack(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    let Some(Value::String(name)) = args.first() else {
        return Ok(Value::Void);
    };
    let name = name.to_string();
    Ok(load_data_pack_value(vm, &name))
}

fn scripts_save_data_pack(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut ok = false;
    if args.len() >= 2 {
        let file = arg_str(args, 0);
        let mut body = Vec::new();
        if serialize_value(vm, &args[1], &mut body, 0) {
            let mut out: Vec<u8> = Vec::new();
            if let Some(Value::Octet(thumb)) = args.get(3) {
                if thumb.len() >= 2 {
                    out.extend_from_slice(thumb);
                }
            }
            out.extend_from_slice(b"TJS/ns0\0");
            out.extend_from_slice(&[0u8; 8]);
            out.extend_from_slice(&body);
            if let Some(h) = host_handle(vm) {
                if h.borrow().storage.write(&file, &out).is_ok() {
                    ok = true;
                }
            }
        }
    }
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn scripts_make_data_pack_digest(
    _vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let mut h: u64 = 1469598103934665603;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for b in bytes {
            *h ^= *b as u64;
            *h = h.wrapping_mul(1099511628211);
        }
    };
    for a in args {
        match a {
            Value::String(s) => feed(&mut h, s.as_bytes()),
            Value::Integer(i) => feed(&mut h, &i.to_le_bytes()),
            Value::Real(r) => feed(&mut h, &((*r as i64).to_le_bytes())),
            _ => {
                let i = tjs2::ops::to_integer(a);
                feed(&mut h, &i.to_le_bytes());
            }
        }
        h ^= 0x7c;
        h = h.wrapping_mul(1099511628211);
    }
    let s = format!("{:016x}", h);
    Ok(Value::string(s))
}

fn encode_layer_thumb(px: &[u8], w: u32, h: u32, ext: &str) -> Option<Vec<u8>> {
    let rgba = image::RgbaImage::from_raw(w, h, px.to_vec())?;
    let mut out = Vec::new();
    if ext.starts_with("png") {
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        use image::ImageEncoder;
        enc.write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
            .ok()?;
        return Some(out);
    }
    if ext.starts_with("jpg") || ext.starts_with("jpeg") {
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        enc.encode_image(&rgb).ok()?;
        return Some(out);
    }
    let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
    rgb.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Bmp)
        .ok()?;
    Some(out)
}

fn scripts_make_data_pack_thumb(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let Some(Value::Object(layer_id)) = args.first() else {
        return Ok(Value::Void);
    };
    let mut ext = "bmp".to_string();
    if let Some(Value::String(s)) = args.get(1) {
        let req = s.to_lowercase();
        let req = req.trim_start_matches('.');
        if matches!(req, "png" | "jpg" | "jpeg" | "bmp") {
            ext = req.to_string();
        }
    }
    let (px, w, h) = {
        let Ok(st) = vm.native_state::<LayerState>(*layer_id) else {
            return Ok(Value::Void);
        };
        if st.image_width <= 0 || st.image_height <= 0 {
            return Ok(Value::Void);
        }
        (st.pixels.clone(), st.image_width as u32, st.image_height as u32)
    };
    if px.len() < (w as usize) * (h as usize) * 4 {
        return Ok(Value::Void);
    }
    let Some(buf) = encode_layer_thumb(&px, w, h, &ext) else {
        return Ok(Value::Void);
    };
    Ok(Value::Octet(Rc::from(buf.into_boxed_slice())))
}

fn storages_save_octet(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut ok = false;
    if args.len() >= 2 {
        let file = arg_str(args, 0);
        let data: Option<Vec<u8>> = match &args[1] {
            Value::Octet(b) => Some(b.to_vec()),
            Value::String(s) => Some(s.as_bytes().to_vec()),
            _ => None,
        };
        if let Some(data) = data {
            if let Some(h) = host_handle(vm) {
                if h.borrow().storage.write(&file, &data).is_ok() {
                    ok = true;
                }
            }
        }
    }
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn storages_load_octet(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Ok(Value::Void);
    }
    let file = arg_str(args, 0);
    let raw = krkr_core::main::plugin::storage_read_vm(vm, &file);
    match raw {
        Some(bytes) if !bytes.is_empty() => {
            Ok(Value::Octet(Rc::from(bytes.into_boxed_slice())))
        }
        _ => Ok(Value::Void),
    }
}

// ---------------------------------------------------------------------------
// SliceLayer / SliceLoader
// ---------------------------------------------------------------------------

struct SliceLoaderState {
    owner: Option<ObjId>,
}

impl Default for SliceLoaderState {
    fn default() -> Self {
        SliceLoaderState { owner: None }
    }
}

impl NativeState for SliceLoaderState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(o) = self.owner {
            out.push(o);
        }
    }
}

fn slice_loader_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let owner = args.first().and_then(|v| v.as_object());
    let st = vm.native_state_mut::<SliceLoaderState>(this)?;
    st.owner = owner;
    Ok(Value::Void)
}

fn load_into_layer(vm: &mut Vm, layer: ObjId, storage: &str) {
    let _ = vm.call_method(
        Value::Object(layer),
        "loadImages",
        vec![Value::string(storage.to_string())],
    );
    let _ = vm.call_method(Value::Object(layer), "setSizeToImageSize", Vec::new());
    let _ = vm.call_method(Value::Object(layer), "update", Vec::new());
}

fn slice_loader_load_normal_image(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let mut ok = false;
    if args.len() >= 2 {
        if let (Some(Value::String(storage)), Some(layer)) =
            (args.first(), args.get(1).and_then(|v| v.as_object()))
        {
            load_into_layer(vm, layer, storage);
            ok = true;
        }
    }
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn slice_loader_load_sliced_image(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let mut ok = false;
    if args.len() >= 3 {
        if let (Some(Value::String(storage)), Some(layers_id)) = (
            args.first(),
            args.get(2).and_then(|v| v.as_object()),
        ) {
            if let Some(layers) = vm.array_items(layers_id) {
                for v in layers {
                    if let Some(layer) = v.as_object() {
                        load_into_layer(vm, layer, storage);
                        ok = true;
                    }
                }
            }
        }
    }
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn slice_loader_load_images(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut ok = false;
    if let Some(Value::String(storage)) = args.first() {
        let owner = vm.native_state::<SliceLoaderState>(this)?.owner;
        if let Some(layer) = owner {
            load_into_layer(vm, layer, storage);
            ok = true;
        }
    }
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn slice_loader_set_slice_prop(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.len() >= 2 {
        let name = arg_str(args, 0);
        let owner = vm.native_state::<SliceLoaderState>(this)?.owner;
        if let Some(layer) = owner {
            let val = args[1].clone();
            vm.set_property(layer, &name, val)?;
        }
    }
    Ok(Value::Void)
}

fn slice_loader_get_delayed(
    _vm: &mut Vm,
    _this: ObjId,
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn slice_loader_set_delayed(
    _vm: &mut Vm,
    _this: ObjId,
    _val: Value,
) -> Result<(), TjsThrow> {
    Ok(())
}

fn slice_loader_noop_construct(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class SliceLayer: SLICE_LAYER_CLASS {
        name: "SliceLayer";
        state: ();
        construct: slice_loader_noop_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
        }
    }
}

native_class! {
    class SliceLoader: SLICE_LOADER_CLASS {
        name: "SliceLoader";
        state: SliceLoaderState;
        construct: slice_loader_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (static method "loadNormalImage" => slice_loader_load_normal_image),
            (static method "loadSlicedImage" => slice_loader_load_sliced_image),
            (method "loadImages" => slice_loader_load_images),
            (method "setSliceProp" => slice_loader_set_slice_prop),
            (getter "sliceDelayed" => slice_loader_get_delayed),
            (setter "sliceDelayed" => slice_loader_set_delayed),
        }
    }
}

// ---------------------------------------------------------------------------
// Layer.copyRaster (layerExRaster.dll)
// ---------------------------------------------------------------------------

fn layer_copy_raster(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let arg_int = |i: usize| -> i64 {
        match args.get(i) {
            Some(Value::Integer(v)) => *v,
            Some(Value::Real(r)) => *r as i64,
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
            _ => 0,
        }
    };
    let Some(src_id) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    let maxh = arg_int(1);
    let lines = arg_int(2).max(1) as f64;
    let cycle = arg_int(3).max(1) as f64;
    let time = arg_int(4) as f64;
    let (sw, sh, spx) = {
        let st = vm.native_state::<LayerState>(src_id)?;
        (st.image_width, st.image_height, st.pixels.clone())
    };
    let (dw, dh) = {
        let st = vm.native_state::<LayerState>(this)?;
        (st.image_width, st.image_height)
    };
    if sw != dw || sh != dh || sw <= 0 || sh <= 0 {
        return Ok(Value::Void);
    }
    let mut st = vm.native_state_mut::<LayerState>(this)?;
    let w = st.image_width as usize;
    let h = st.image_height as usize;
    if spx.len() < w * h * 4 || st.pixels.len() < w * h * 4 {
        return Ok(Value::Void);
    }
    let omega = 2.0 * std::f64::consts::PI / lines;
    let cur_h = maxh as f64;
    let mut rad = -omega * time / cycle * ((h as f64) / 2.0);
    for n in 0..h {
        let d = ((rad.sin() * cur_h) as i64) as isize;
        rad += omega;
        let src_row = n * w * 4;
        let dst_row = n * w * 4;
        if d >= 0 {
            let d = d as usize;
            if d >= w {
                continue;
            }
            let count = (w - d) * 4;
            let src = &spx[src_row..src_row + count];
            st.pixels[dst_row + d * 4..dst_row + d * 4 + count].copy_from_slice(src);
        } else {
            let d = (-d) as usize;
            if d >= w {
                continue;
            }
            let count = (w - d) * 4;
            let src = &spx[src_row + d * 4..src_row + d * 4 + count];
            st.pixels[dst_row..dst_row + count].copy_from_slice(src);
        }
    }
    st.touch_image();
    drop(st);
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

const fn smethod(name: &'static str, func: NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(func),
    }
}

const fn lmethod(name: &'static str, func: NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(func),
    }
}

static SCRIPTS_MEMBERS: &[NativeMemberDef] = &[
    smethod("loadDataPack", scripts_load_data_pack),
    smethod("saveDataPack", scripts_save_data_pack),
    smethod("makeDataPackDigest", scripts_make_data_pack_digest),
    smethod("makeDataPackThumb", scripts_make_data_pack_thumb),
];

static STORAGES_MEMBERS: &[NativeMemberDef] = &[
    smethod("saveOctet", storages_save_octet),
    smethod("loadOctet", storages_load_octet),
];

static LAYER_RASTER_MEMBERS: &[NativeMemberDef] = &[lmethod("copyRaster", layer_copy_raster)];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    for module in [
        "layerExBTOA.dll",
        "layerExImage.dll",
        "layerExRaster.dll",
        "addFont.dll",
    ] {
        let _ = krkr_core::main::plugin::link_plugin(ctx.vm(), module);
    }
    ctx.attach_native_members("Scripts", SCRIPTS_MEMBERS)?;
    ctx.attach_native_members("Storages", STORAGES_MEMBERS)?;
    if let Some(&sid) = ctx.vm().native_classes.get("Scripts") {
        ctx.vm().mark_prop_sticky(sid, "loadDataPack");
        // AfterInit.tjs also replaces saveDataPack with a Dictionary.saveStruct
        // fallback that drops the thumbnail octet; keep the native pack writer
        // so save slots stay loadable as both image preview and TJS/ns0 data.
        ctx.vm().mark_prop_sticky(sid, "saveDataPack");
    }
    ctx.register_native_class(&SLICE_LAYER_CLASS)?;
    ctx.register_native_class(&SLICE_LOADER_CLASS)?;
    let loader_id = ctx.vm().native_classes.get("SliceLoader").copied();
    let layer_cls = ctx.vm().get_global("SliceLayer").as_object();
    if let (Some(loader_id), Some(layer_cls)) = (loader_id, layer_cls) {
        ctx.vm()
            .put_prop(layer_cls, "SliceLoader", Value::Object(loader_id));
        let cfg = tjs2::new_dictionary(ctx.vm());
        let _ = ctx
            .vm()
            .set_prop_value(&cfg, "height", Value::Integer(16384));
        let _ = ctx
            .vm()
            .set_prop_value(&cfg, "width", Value::Integer(16384));
        ctx.vm().put_prop(layer_cls, "Config", cfg);
    }
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "PackinOne.dll",
    register,
    unregister: None,
};

fn register_raster(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", LAYER_RASTER_MEMBERS)?;
    Ok(())
}

pub static LAYEREX_RASTER_PLUGIN: PluginDef = PluginDef {
    name: "layerExRaster.dll",
    register: register_raster,
    unregister: None,
};
