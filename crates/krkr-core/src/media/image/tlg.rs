//! TLG5 / TLG6 image decoder (kirikiri's native lossless image format).
//!
//! Ported from the original C++ implementations (LoadTLG.cpp + tvpgl TLG
//! routines) using safe Rust arithmetic.

use crate::media::image::{ImageError, ImageRgba};

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }
    fn read_u8(&mut self) -> Result<u8, ImageError> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or_else(|| ImageError::UnsupportedFormat)?;
        self.pos += 1;
        Ok(b)
    }
    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ImageError> {
        if self.pos + n > self.data.len() {
            return Err(ImageError::UnsupportedFormat);
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn read_i32(&mut self) -> Result<i32, ImageError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn skip(&mut self, n: usize) -> Result<(), ImageError> {
        if self.pos + n > self.data.len() {
            return Err(ImageError::UnsupportedFormat);
        }
        self.pos += n;
        Ok(())
    }
}

pub fn decode_tlg(bytes: &[u8]) -> Result<ImageRgba, ImageError> {
    if bytes.len() < 11 {
        return Err(ImageError::UnsupportedFormat);
    }
    let magic = &bytes[0..11];
    let mut off = 0usize;
    if magic == b"TLG0.0\x00sds\x1a" {
        let mut r = Reader::new(bytes);
        r.skip(11)?;
        let rawlen = r.read_i32()? as usize;
        let inner_start = 15;
        if inner_start + 11 > bytes.len() {
            return Err(ImageError::UnsupportedFormat);
        }
        let _ = rawlen;
        if &bytes[inner_start..inner_start + 11] == b"TLG5.0\x00raw\x1a" {
            return decode_tlg5(bytes, inner_start + 11);
        } else if &bytes[inner_start..inner_start + 11] == b"TLG6.0\x00raw\x1a" {
            return decode_tlg6(bytes, inner_start + 11);
        }
        return Err(ImageError::UnsupportedFormat);
    }
    off += 11;
    if &magic[0..5] == b"TLG5." {
        decode_tlg5(bytes, off)
    } else if &magic[0..5] == b"TLG6." {
        decode_tlg6(bytes, off)
    } else {
        Err(ImageError::UnsupportedFormat)
    }
}

// ---------------------------------------------------------------------------
// TLG5
// ---------------------------------------------------------------------------

fn tlg5_decompress_slide(
    out: &mut [u8],
    inn: &[u8],
    text: &mut [u8; 4096],
    initial_r: usize,
) -> usize {
    let mut r = initial_r & 0xfff;
    let mut flags: u32 = 0;
    let mut ip = 0usize;
    let mut op = 0usize;
    let inlim = inn.len();
    while ip < inlim {
        flags >>= 1;
        if (flags & 0x100) == 0 {
            if ip >= inlim {
                break;
            }
            flags = inn[ip] as u32 | 0xff00;
            ip += 1;
            if flags == 0xff00 && r < 4096 - 8 && ip < inlim.saturating_sub(8) {
                for i in 0..8 {
                    let b = inn[ip + i];
                    if op < out.len() {
                        out[op] = b;
                    }
                    op += 1;
                    text[(r + i) & 0xfff] = b;
                }
                r = (r + 8) & 0xfff;
                ip += 8;
                flags = 0;
                continue;
            }
        }
        if flags & 1 != 0 {
            if ip + 2 > inlim {
                break;
            }
            let in16 = u16::from_le_bytes([inn[ip], inn[ip + 1]]);
            ip += 2;
            let mut mpos = (in16 & 0x0fff) as usize;
            let mut mlen = ((in16 >> 12) as usize) + 3;
            if mlen == 18 {
                if ip >= inlim {
                    break;
                }
                mlen += inn[ip] as usize;
                ip += 1;
            }
            for _ in 0..mlen {
                let b = text[mpos & 0xfff];
                if op < out.len() {
                    out[op] = b;
                }
                op += 1;
                text[r & 0xfff] = b;
                r = (r + 1) & 0xfff;
                mpos = (mpos + 1) & 0xfff;
            }
        } else {
            if ip >= inlim {
                break;
            }
            let b = inn[ip];
            ip += 1;
            if op < out.len() {
                out[op] = b;
            }
            op += 1;
            text[r & 0xfff] = b;
            r = (r + 1) & 0xfff;
        }
    }
    r
}

fn decode_tlg5(bytes: &[u8], start: usize) -> Result<ImageRgba, ImageError> {
    let mut r_reader = Reader::new(bytes);
    r_reader.pos = start;
    let colors = r_reader.read_u8()? as usize;
    let width = r_reader.read_i32()? as i64;
    let height = r_reader.read_i32()? as i64;
    let blockheight = r_reader.read_i32()? as i64;
    if !(colors == 3 || colors == 4) || width <= 0 || height <= 0 || blockheight <= 0 {
        return Err(ImageError::UnsupportedFormat);
    }
    let width = width as usize;
    let height = height as usize;
    let blockheight = blockheight as usize;
    let blockcount = ((height - 1) / blockheight) + 1;
    r_reader.skip(blockcount * 4)?;
    let mut pixels = vec![0u8; width * height * 4];
    let mut outbuf: Vec<Vec<u8>> = (0..colors)
        .map(|_| vec![0u8; blockheight * width + 16])
        .collect();
    let mut text = [0u8; 4096];
    let mut r = 0usize;
    let mut y_blk = 0usize;
    while y_blk < height {
        for c in 0..colors {
            let mark = r_reader.read_u8()?;
            let size = r_reader.read_i32()?;
            if size < 0 {
                return Err(ImageError::UnsupportedFormat);
            }
            let size = size as usize;
            if mark == 0 {
                let inp = r_reader.read_bytes(size)?;
                let buf_len = outbuf[c].len();
                r = tlg5_decompress_slide(&mut outbuf[c][..buf_len], inp, &mut text, r);
            } else {
                let inp = r_reader.read_bytes(size)?;
                let n = size.min(outbuf[c].len());
                outbuf[c][..n].copy_from_slice(&inp[..n]);
            }
        }
        let y_lim = (y_blk + blockheight).min(height);
        let rows = y_lim - y_blk;
        // Previous decoded row in RGBA output order.
        let mut prev_row: Option<Vec<u8>> = if y_blk == 0 {
            None
        } else {
            let py = (y_blk - 1) * width * 4;
            Some(pixels[py..py + width * 4].to_vec())
        };
        for j in 0..rows {
            let y = y_blk + j;
            let cur_start = y * width * 4;
            let mut row = vec![0u8; width * 4];
            // Channel order: TLG5 stores B delta (ch0), G (ch1), R delta (ch2),
            // A (ch3) relative to the reference pixel layout.
            match colors {
                3 => {
                    let (c0, c1, c2) = (
                        &outbuf[0][j * width..j * width + width],
                        &outbuf[1][j * width..j * width + width],
                        &outbuf[2][j * width..j * width + width],
                    );
                    let (mut pr, mut pg, mut pb) = (0u8, 0u8, 0u8);
                    for x in 0..width {
                        let gv = c1[x];
                        let bv = c0[x].wrapping_add(gv);
                        let rv = c2[x].wrapping_add(gv);
                        pr = pr.wrapping_add(rv);
                        pg = pg.wrapping_add(gv);
                        pb = pb.wrapping_add(bv);
                        if let Some(prev) = &prev_row {
                            row[x * 4] = pr.wrapping_add(prev[x * 4]);
                            row[x * 4 + 1] = pg.wrapping_add(prev[x * 4 + 1]);
                            row[x * 4 + 2] = pb.wrapping_add(prev[x * 4 + 2]);
                        } else {
                            row[x * 4] = pr;
                            row[x * 4 + 1] = pg;
                            row[x * 4 + 2] = pb;
                        }
                        row[x * 4 + 3] = 255;
                    }
                }
                4 => {
                    let c0 = &outbuf[0][j * width..j * width + width];
                    let c1 = &outbuf[1][j * width..j * width + width];
                    let c2 = &outbuf[2][j * width..j * width + width];
                    let c3 = &outbuf[3][j * width..j * width + width];
                    let (mut pr, mut pg, mut pb, mut pa) = (0u8, 0u8, 0u8, 0u8);
                    for x in 0..width {
                        let gv = c1[x];
                        let bv = c0[x].wrapping_add(gv);
                        let rv = c2[x].wrapping_add(gv);
                        let av = c3[x];
                        pr = pr.wrapping_add(rv);
                        pg = pg.wrapping_add(gv);
                        pb = pb.wrapping_add(bv);
                        pa = pa.wrapping_add(av);
                        if let Some(prev) = &prev_row {
                            row[x * 4] = pr.wrapping_add(prev[x * 4]);
                            row[x * 4 + 1] = pg.wrapping_add(prev[x * 4 + 1]);
                            row[x * 4 + 2] = pb.wrapping_add(prev[x * 4 + 2]);
                            row[x * 4 + 3] = pa.wrapping_add(prev[x * 4 + 3]);
                        } else {
                            row[x * 4] = pr;
                            row[x * 4 + 1] = pg;
                            row[x * 4 + 2] = pb;
                            row[x * 4 + 3] = pa;
                        }
                    }
                }
                _ => unreachable!(),
            }
            pixels[cur_start..cur_start + width * 4].copy_from_slice(&row);
            prev_row = Some(row);
        }
        y_blk += blockheight;
    }
    Ok(ImageRgba {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}

// ---------------------------------------------------------------------------
// TLG6
// ---------------------------------------------------------------------------

struct GolombTables {
    leading: [u8; 4096],
    bitlen: Vec<[u8; 4]>, // index 0..1023 -> k per n
}

fn build_golomb_tables() -> GolombTables {
    let mut leading = [0u8; 4096];
    for i in 0..4096usize {
        let mut cnt = 0usize;
        let mut j = 1usize;
        while j != 4096 && (i & j) == 0 {
            j <<= 1;
            cnt += 1;
        }
        cnt += 1;
        if j == 4096 {
            cnt = 0;
        }
        leading[i] = cnt as u8;
    }
    const COMPRESSED: [[i32; 9]; 4] = [
        [3, 7, 15, 27, 63, 108, 223, 448, 130],
        [3, 5, 13, 24, 51, 95, 192, 384, 257],
        [2, 5, 12, 21, 39, 86, 155, 320, 384],
        [2, 3, 9, 18, 33, 61, 129, 258, 511],
    ];
    let mut bitlen = vec![[0u8; 4]; 1024];
    for n in 0..4 {
        let mut a = 0usize;
        for i in 0..9 {
            for _ in 0..COMPRESSED[n][i] {
                if a < 1024 {
                    bitlen[a][n] = i as u8;
                }
                a += 1;
            }
        }
    }
    GolombTables { leading, bitlen }
}

#[inline]
fn fetch32(pool: &[u8], pos: usize) -> u32 {
    let g = |i: usize| -> u32 { pool.get(pos + i).copied().unwrap_or(0) as u32 };
    g(0) | (g(1) << 8) | (g(2) << 16) | (g(3) << 24)
}

/// Decode Golomb values into the pixel-buffer byte layout. `offset` is the
/// channel byte offset (0..3); `first` selects the special variant used for
/// the first channel (clears the other bytes / writes a full zero word).
fn decode_golomb(
    pixelbuf: &mut [u8],
    pixel_count: usize,
    pool: &[u8],
    offset: usize,
    first: bool,
    tables: &GolombTables,
) {
    let mut n: i32 = 3;
    let mut a: i32 = 0;
    let mut bit_pos: u32 = 1;
    let mut p: usize = 0;
    let mut zero = if (pool.first().copied().unwrap_or(0) & 1) != 0 {
        0u8
    } else {
        1u8
    };
    let mut idx = 0usize;
    while idx < pixel_count {
        // running count
        let mut t = fetch32(pool, p) >> bit_pos;
        let mut b = tables.leading[(t & 4095) as usize] as i32;
        let mut bit_count = b;
        while b == 0 {
            bit_count += 12;
            bit_pos += 12;
            p += (bit_pos >> 3) as usize;
            bit_pos &= 7;
            t = fetch32(pool, p) >> bit_pos;
            b = tables.leading[(t & 4095) as usize] as i32;
            bit_count += b;
        }
        bit_pos += b as u32;
        p += (bit_pos >> 3) as usize;
        bit_pos &= 7;
        bit_count -= 1;
        if bit_count < 0 || bit_count > 30 {
            return;
        }
        let mut count = (1i32 << bit_count)
            + ((fetch32(pool, p) >> bit_pos) & ((1u32 << bit_count) - 1)) as i32;
        bit_pos += bit_count as u32;
        p += (bit_pos >> 3) as usize;
        bit_pos &= 7;
        if count <= 0 {
            return;
        }
        if zero != 0 {
            while count > 0 && idx < pixel_count {
                let base = idx * 4;
                if first {
                    pixelbuf[base..base + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else if base + offset < pixelbuf.len() {
                    pixelbuf[base + offset] = 0;
                }
                idx += 1;
                count -= 1;
            }
            zero ^= 1;
        } else {
            while count > 0 && idx < pixel_count {
                let aidx = (a.clamp(0, 1023)) as usize;
                let k = tables.bitlen[aidx][n as usize] as i32;
                let mut t = fetch32(pool, p) >> bit_pos;
                let mut bit_count2;
                let mut b2;
                if t != 0 {
                    b2 = tables.leading[(t & 4095) as usize] as i32;
                    bit_count2 = b2;
                    while b2 == 0 {
                        bit_count2 += 12;
                        bit_pos += 12;
                        p += (bit_pos >> 3) as usize;
                        bit_pos &= 7;
                        t = fetch32(pool, p) >> bit_pos;
                        b2 = tables.leading[(t & 4095) as usize] as i32;
                        bit_count2 += b2;
                    }
                    bit_count2 -= 1;
                } else {
                    p += 5;
                    if p > 0 && p - 1 < pool.len() {
                        bit_count2 = pool[p - 1] as i32;
                    } else {
                        bit_count2 = 0;
                    }
                    bit_pos = 0;
                    t = fetch32(pool, p);
                    b2 = 0;
                }
                let k = k.clamp(0, 15);
                let lowmask = if k == 0 { 0u32 } else { (1u32 << k) - 1 };
                let v: i64 = ((bit_count2 as i64) << k) + (((t >> b2) & lowmask) as i64);
                let sign: i64 = (v & 1) - 1;
                let v2: i64 = v >> 1;
                a = a.wrapping_add(v2 as i32);
                let outv = (((v2 ^ sign).wrapping_add(sign).wrapping_add(1)) & 0xff) as u8;
                let base = idx * 4;
                if first {
                    if base + 4 <= pixelbuf.len() {
                        pixelbuf[base] = outv;
                        pixelbuf[base + 1] = 0;
                        pixelbuf[base + 2] = 0;
                        pixelbuf[base + 3] = 0;
                    }
                } else if base + offset < pixelbuf.len() {
                    pixelbuf[base + offset] = outv;
                }
                idx += 1;
                bit_pos += b2 as u32;
                bit_pos += k as u32;
                p += (bit_pos >> 3) as usize;
                bit_pos &= 7;
                n -= 1;
                if n < 0 {
                    a >>= 1;
                    n = 3;
                }
                count -= 1;
            }
            zero ^= 1;
        }
    }
}

#[inline]
fn make_gt_mask(a: u32, b: u32) -> u32 {
    let tmp2 = !b;
    let mut tmp = (a & tmp2).wrapping_add(((a ^ tmp2) >> 1) & 0x7f7f7f7f) & 0x80808080;
    tmp = ((tmp >> 7).wrapping_add(0x7f7f7f7f)) ^ 0x7f7f7f7f;
    tmp
}

#[inline]
fn packed_bytes_add(a: u32, b: u32) -> u32 {
    let tmp = (((a & b) << 1).wrapping_add((a ^ b) & 0xfefefefe)) & 0x01010100;
    a.wrapping_add(b).wrapping_sub(tmp)
}

#[inline]
fn med2(a: u32, b: u32, c: u32) -> u32 {
    let aa_gt_bb = make_gt_mask(a, b);
    let a_xor_b_and_aa_gt_bb = (a ^ b) & aa_gt_bb;
    let aa = a_xor_b_and_aa_gt_bb ^ a;
    let bb = a_xor_b_and_aa_gt_bb ^ b;
    let n = make_gt_mask(c, bb);
    let nn = make_gt_mask(aa, c);
    let m = !(n | nn);
    (n & aa) | (nn & bb) | (bb & m).wrapping_sub(c & m).wrapping_add(aa & m)
}

#[inline]
fn med(a: u32, b: u32, c: u32, v: u32) -> u32 {
    packed_bytes_add(med2(a, b, c), v)
}

#[inline]
fn avg_packed(x: u32, y: u32) -> u32 {
    ((x & y).wrapping_add(((x ^ y) & 0xfefefefe) >> 1)).wrapping_add((x ^ y) & 0x01010101)
}

#[inline]
fn avg(a: u32, b: u32, _c: u32, v: u32) -> u32 {
    packed_bytes_add(avg_packed(a, b), v)
}

#[inline]
fn chroma_delta(kind: u8, inw: u32) -> u32 {
    let c0 = (inw & 0xff) as u8 as i8 as i32; // B
    let c1 = ((inw >> 8) & 0xff) as u8 as i8 as i32; // G
    let c2 = ((inw >> 16) & 0xff) as u8 as i8 as i32; // R
    let ca = ((inw >> 24) & 0xff) as i32;
    let (bval, gval, rval) = match kind {
        0 => (c0, c1, c2),
        1 => (c0 + c1, c1, c2 + c1),
        2 => (c0, c1 + c0, c2 + c0 + c1),
        3 => (c0 + c2 + c1, c1 + c2, c2),
        4 => (c0 + c2, c1 + c0 + c2, c2 + c0 + c2 + c1),
        5 => (c0 + c2, c1 + c0 + c2, c2),
        6 => (c0 + c1, c1, c2),
        7 => (c0, c1 + c0, c2),
        8 => (c0, c1, c2 + c1),
        9 => (c0 + c1 + c2 + c0, c1 + c2 + c0, c2 + c0),
        10 => (c0 + c2, c1 + c2, c2),
        11 => (c0, c1 + c0, c2 + c0),
        12 => (c0, c1 + c2 + c0, c2 + c0),
        13 => (c0 + c1, c1 + c2 + c0 + c1, c2 + c0 + c1),
        14 => (c0 + c1 + c2, c1 + c2, c2 + c0 + c1 + c2),
        15 => (c0, c1 + (c0 << 1), c2 + (c0 << 1)),
        _ => (c0, c1, c2),
    };
    let b_ok = (bval as u32) & 0xff;
    let g_ok = (gval as u32) & 0xff;
    let r_ok = (rval as u32) & 0xff;
    let a_ok = (ca as u32) & 0xff;
    ((b_ok << 16) | (g_ok << 8) | r_ok | (a_ok << 24)) as u32
}

#[allow(clippy::too_many_arguments)]
fn decode_line_generic(
    prevline: &[u32],
    curline: &mut [u32],
    width: usize,
    start_block: usize,
    block_limit: usize,
    filtertypes: &[u8],
    skipblockbytes: usize,
    in_words: &[u32],
    base_offset: usize,
    initialp: u32,
    oddskip: i32,
    dir: i32,
) {
    let mut p: u32;
    let mut up: u32;
    let step: i32 = if (dir & 1) != 0 { 1 } else { -1 };
    let mut cx = start_block * 8;
    if start_block > 0 {
        let bi = start_block * 8 - 1;
        if bi < curline.len() && bi < prevline.len() {
            p = curline[bi];
            up = prevline[bi];
        } else {
            p = initialp;
            up = initialp;
        }
    } else {
        p = initialp;
        up = initialp;
    }
    let mut ip: isize = (base_offset + skipblockbytes * start_block) as isize;
    for i in start_block..block_limit {
        if i >= filtertypes.len() || cx >= width {
            break;
        }
        let mut w = width - i * 8;
        if w > 8 {
            w = 8;
        }
        let ww = w as isize;
        if step == -1 {
            ip += ww - 1;
        }
        if (i & 1) != 0 {
            ip += oddskip as isize * ww;
        }
        let kind = filtertypes[i];
        if kind > 31 {
            return;
        }
        let use_avg = kind & 1 != 0;
        let base_kind = kind >> 1;
        for _ in 0..ww {
            let inw = in_words
                .get(ip.max(0) as usize)
                .copied()
                .unwrap_or(0);
            let delta = chroma_delta(base_kind, inw);
            let u = *prevline.get(cx).unwrap_or(&initialp);
            p = if use_avg {
                avg(p, u, up, delta)
            } else {
                med(p, u, up, delta)
            };
            up = u;
            if let Some(slot) = curline.get_mut(cx) {
                *slot = p;
            }
            cx += 1;
            ip += step as isize;
        }
        if step == 1 {
            ip += skipblockbytes as isize - ww;
        } else {
            ip += skipblockbytes as isize + 1;
        }
        if (i & 1) != 0 {
            ip -= oddskip as isize * ww;
        }
    }
}

fn decode_tlg6(bytes: &[u8], start: usize) -> Result<ImageRgba, ImageError> {
    let mut r = Reader::new(bytes);
    r.pos = start;
    let hdr = r.read_bytes(4)?;
    let colors = hdr[0] as usize;
    if !(colors == 1 || colors == 3 || colors == 4) || hdr[1] != 0 || hdr[2] != 0 || hdr[3] != 0 {
        return Err(ImageError::UnsupportedFormat);
    }
    let width = r.read_i32()?;
    let height = r.read_i32()?;
    let max_bit_length = r.read_i32()?;
    if width <= 0 || height <= 0 || max_bit_length <= 0 || max_bit_length > (1 << 24) {
        return Err(ImageError::UnsupportedFormat);
    }
    let width = width as usize;
    let height = height as usize;
    let tables = build_golomb_tables();
    let x_block_count = (width + 7) / 8;
    let y_block_count = (height + 7) / 8;
    let main_count = width / 8;
    let fraction = width - main_count * 8;
    // LZSS text for filter types
    let mut lzss_text = [0u8; 4096];
    {
        let mut pos = 0usize;
        for i in 0..32u32 {
            for j in 0..16u32 {
                let iv = i * 0x01010101;
                let jv = j * 0x01010101;
                for b in iv.to_le_bytes() {
                    lzss_text[pos] = b;
                    pos += 1;
                }
                for b in jv.to_le_bytes() {
                    lzss_text[pos] = b;
                    pos += 1;
                }
            }
        }
    }
    let inbuf_size = r.read_i32()?;
    if inbuf_size < 0 {
        return Err(ImageError::UnsupportedFormat);
    }
    let inbuf = r.read_bytes(inbuf_size as usize)?;
    let mut filter_types = vec![0u8; x_block_count * y_block_count + 16];
    tlg5_decompress_slide(&mut filter_types, inbuf, &mut lzss_text, 0);

    let mut pixels = vec![0u8; width * height * 4];
    let initialp: u32 = if colors == 3 { 0xff000000 } else { 0 };
    let mut prevline = vec![initialp; width];
    let mut y = 0usize;
    while y < height {
        let ylim = (y + 8).min(height);
        let pixel_count = (ylim - y) * width;
        let mut pbytes = vec![0u8; pixel_count * 4];
        for c in 0..colors {
            let bit_length_raw = r.read_i32()?;
            let _method = (bit_length_raw >> 30) & 3;
            let bit_length = (bit_length_raw & 0x3fffffff) as usize;
            let byte_length = (bit_length + 7) / 8;
            let pool = r.read_bytes(byte_length)?;
            let mut padded = vec![0u8; byte_length + 16];
            padded[..byte_length].copy_from_slice(pool);
            if c == 0 && colors != 1 {
                decode_golomb(&mut pbytes, pixel_count, &padded, 0, true, &tables);
            } else {
                decode_golomb(&mut pbytes, pixel_count, &padded, c, false, &tables);
            }
        }
        // Convert channel bytes to input words: bytes [R,G,B,A] (c0..c3) in
        // little-endian order.
        let mut in_words = vec![0u32; pixel_count];
        for i in 0..pixel_count {
            let b = &pbytes[i * 4..i * 4 + 4];
            in_words[i] = b[0] as u32 | ((b[1] as u32) << 8) | ((b[2] as u32) << 16) | ((b[3] as u32) << 24);
        }
        let skipbytes = (ylim - y) * 8;
        let ft = &filter_types[(y / 8) * x_block_count..];
        for yy in y..ylim {
            let mut curline = vec![initialp; width];
            let dir = ((yy & 1) ^ 1) as i32;
            let oddskip = ((ylim - yy - 1) as i32) - ((yy - y) as i32);
            if main_count > 0 {
                let start = if width < 8 { width } else { 8 } * (yy - y);
                decode_line_generic(
                    &prevline, &mut curline, width, 0, main_count, ft, skipbytes,
                    &in_words, start, initialp, oddskip, dir,
                );
            }
            if main_count != x_block_count {
                let mut ww = fraction;
                if ww > 8 {
                    ww = 8;
                }
                let start = ww * (yy - y);
                decode_line_generic(
                    &prevline, &mut curline, width, main_count, x_block_count, ft, skipbytes,
                    &in_words, start, initialp, oddskip, dir,
                );
            }
            // store row (TVP word layout: R low byte, G, B, A high)
            let row_start = yy * width * 4;
            for x in 0..width {
                let w = curline[x];
                let i = row_start + x * 4;
                pixels[i] = (w & 0xff) as u8; // R
                pixels[i + 1] = ((w >> 8) & 0xff) as u8; // G
                pixels[i + 2] = ((w >> 16) & 0xff) as u8; // B
                pixels[i + 3] = ((w >> 24) & 0xff) as u8; // A
            }
            prevline.copy_from_slice(&curline);
        }
        y += 8;
    }
    Ok(ImageRgba {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
