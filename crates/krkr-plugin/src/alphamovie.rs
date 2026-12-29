//! Rust port of the reference `AlphaMovie.dll` plugin
//! (`engine/krkr/src/plugins/AlphaMovie.cpp`): decodes `.amv` alpha-movie
//! files (custom JPEG-like YUV420 blocks + zlib alpha plane or YUVA420P)
//! and exposes the `AlphaMovie` native class used by `GFX_AMovie.tjs`.

use std::io::Read;
use std::rc::Rc;
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;
use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{native_class, NativeState, ObjId, TjsThrow, Value, Vm};

const LUMA_AC_BITS: [u8; 16] = [0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d];
const LUMA_AC_VALS: [u8; 162] = [0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa];

const LUMA_DC_BITS: [u8; 16] = [0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const LUMA_DC_VALS: [u8; 12] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b];

const CHROMA_AC_BITS: [u8; 16] = [0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77];
const CHROMA_AC_VALS: [u8; 162] = [0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa];

const CHROMA_DC_BITS: [u8; 16] = [0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const CHROMA_DC_VALS: [u8; 12] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b];

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44,
    51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

struct HuffTable {
    bits: [u8; 16],
    values: &'static [u8],
    value_count: usize,
}

impl HuffTable {
    fn new(bits: [u8; 16], values: &'static [u8], value_count: usize) -> Self {
        HuffTable {
            bits,
            values,
            value_count,
        }
    }

    /// Decode one Huffman symbol (MSB-first bitstream).
    fn decode(&self, br: &mut BitReader) -> Option<u8> {
        let mut code: u32 = 0;
        let mut first_code: u32 = 0;
        let mut sym_base: usize = 0;
        for len in 1..=16usize {
            code = (code << 1) | br.read_bits(1);
            let count = self.bits[len - 1] as u32;
            if count > 0 {
                if code >= first_code && code < first_code + count {
                    let idx = sym_base + (code - first_code) as usize;
                    if idx < self.value_count && idx < self.values.len() {
                        return Some(self.values[idx]);
                    }
                    return Some(0);
                }
            }
            sym_base += count as usize;
            first_code = (first_code + count) << 1;
        }
        None
    }
}

struct AmvTables {
    chroma_dc: HuffTable,
    chroma_ac: HuffTable,
    luma_dc: HuffTable,
    luma_ac: HuffTable,
}

fn tables() -> &'static AmvTables {
    static TABLES: OnceLock<AmvTables> = OnceLock::new();
    TABLES.get_or_init(|| AmvTables {
        chroma_dc: HuffTable::new(CHROMA_DC_BITS, &CHROMA_DC_VALS, 11),
        chroma_ac: HuffTable::new(CHROMA_AC_BITS, &CHROMA_AC_VALS, 162),
        luma_dc: HuffTable::new(LUMA_DC_BITS, &LUMA_DC_VALS, 12),
        luma_ac: HuffTable::new(LUMA_AC_BITS, &LUMA_AC_VALS, 162),
    })
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }

    fn read_bits(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = self.data.get(self.pos >> 3).copied().unwrap_or(0);
            let bit = ((byte >> (7 - (self.pos & 7))) & 1) as u32;
            v = (v << 1) | bit;
            self.pos += 1;
        }
        v
    }
}

fn sign_extend(value: i32, bits: u32) -> i32 {
    if bits == 0 {
        return 0;
    }
    let sign = 1i32 << (bits - 1);
    if value < sign {
        value - ((1 << bits) - 1)
    } else {
        value
    }
}

fn clamp_u8(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

// ---------------------------------------------------------------------------
// IDCT (ported from the plugin's IJG-style integer IDCT)
// ---------------------------------------------------------------------------

const FIX_0_298631336: i64 = 2446;
const FIX_0_390180644: i64 = 3196;
const FIX_0_541196100: i64 = 4433;
const FIX_0_765366865: i64 = 6270;
const FIX_0_899976223: i64 = 7373;
const FIX_1_175875602: i64 = 9633;
const FIX_1_501321110: i64 = 12299;
const FIX_1_847759065: i64 = 15137;
const FIX_1_961570560: i64 = 16069;
const FIX_2_053119869: i64 = 16819;
const FIX_2_562915447: i64 = 20995;
const FIX_3_072711026: i64 = 25172;
const CONST_BITS: u32 = 13;
const PASS1_BITS: u32 = 1;

#[inline]
fn descale(x: i64, n: u32) -> i64 {
    (x + (1i64 << (n - 1))) >> n
}

#[inline]
fn range_limit(v: i64) -> u8 {
    let idx = (v & 1023) as usize;
    if idx < 128 {
        (idx + 128) as u8
    } else if idx < 512 {
        255
    } else if idx < 896 {
        0
    } else {
        (idx - 896) as u8
    }
}

fn fill_8x8(out: &mut [u8], pitch: usize, value: u8) {
    for row in 0..8 {
        let start = row * pitch;
        if start + 8 <= out.len() {
            out[start..start + 8].fill(value);
        }
    }
}

fn jpeg_idct_data(block: &[i16; 64], qtbl: &[u8; 64], out: &mut [u8], pitch: usize) {
    let mut ws = [0i64; 64];
    for col in 0..8usize {
        let mut ac_zero = true;
        for row in 1..8 {
            if block[col + 8 * row] != 0 {
                ac_zero = false;
                break;
            }
        }
        if ac_zero {
            let dcval = ((block[col] as i64) * (qtbl[col] as i64)) << PASS1_BITS;
            for row in 0..8 {
                ws[row * 8 + col] = dcval;
            }
            continue;
        }
        let mut z2 = (block[col + 16] as i64) * (qtbl[col + 16] as i64);
        let mut z3 = (block[col + 48] as i64) * (qtbl[col + 48] as i64);
        let z1 = (z2 + z3) * FIX_0_541196100;
        let tmp2 = z1 + z3 * (-FIX_1_847759065);
        let tmp3 = z1 + z2 * FIX_0_765366865;
        z2 = (block[col] as i64) * (qtbl[col] as i64);
        z3 = (block[col + 32] as i64) * (qtbl[col + 32] as i64);
        let tmp0 = (z2 + z3) << CONST_BITS;
        let tmp1 = (z2 - z3) << CONST_BITS;
        let tmp10 = tmp0 + tmp3;
        let tmp13 = tmp0 - tmp3;
        let tmp11 = tmp1 + tmp2;
        let tmp12 = tmp1 - tmp2;

        let mut t0 = (block[col + 56] as i64) * (qtbl[col + 56] as i64);
        let mut t1 = (block[col + 40] as i64) * (qtbl[col + 40] as i64);
        let mut t2 = (block[col + 24] as i64) * (qtbl[col + 24] as i64);
        let mut t3 = (block[col + 8] as i64) * (qtbl[col + 8] as i64);
        let z1 = t0 + t3;
        let z2 = t1 + t2;
        let z3 = t0 + t2;
        let z4 = t1 + t3;
        let z5 = (z3 + z4) * FIX_1_175875602;
        t0 *= FIX_0_298631336;
        t1 *= FIX_2_053119869;
        t2 *= FIX_3_072711026;
        t3 *= FIX_1_501321110;
        let z1 = z1 * (-FIX_0_899976223);
        let z2 = z2 * (-FIX_2_562915447);
        let mut z3 = z3 * (-FIX_1_961570560);
        let mut z4 = z4 * (-FIX_0_390180644);
        z3 += z5;
        z4 += z5;
        t0 += z1 + z3;
        t1 += z2 + z4;
        t2 += z2 + z3;
        t3 += z1 + z4;

        let sh = CONST_BITS - PASS1_BITS;
        ws[0 * 8 + col] = descale(tmp10 + t3, sh);
        ws[7 * 8 + col] = descale(tmp10 - t3, sh);
        ws[1 * 8 + col] = descale(tmp11 + t2, sh);
        ws[6 * 8 + col] = descale(tmp11 - t2, sh);
        ws[2 * 8 + col] = descale(tmp12 + t1, sh);
        ws[5 * 8 + col] = descale(tmp12 - t1, sh);
        ws[3 * 8 + col] = descale(tmp13 + t0, sh);
        ws[4 * 8 + col] = descale(tmp13 - t0, sh);
    }
    // Pass 2: rows.
    for row in 0..8usize {
        let src = &ws[row * 8..row * 8 + 8];
        let dst = &mut out[row * pitch..row * pitch + 8];
        let mut ac_zero = true;
        for i in 1..8 {
            if src[i] != 0 {
                ac_zero = false;
                break;
            }
        }
        if ac_zero {
            let dc = range_limit(descale(src[0], PASS1_BITS + 3));
            dst.fill(dc);
            continue;
        }
        let z2 = src[2];
        let z3 = src[6];
        let z1 = (z2 + z3) * FIX_0_541196100;
        let tmp2 = z1 + z3 * (-FIX_1_847759065);
        let tmp3 = z1 + z2 * FIX_0_765366865;
        let tmp0 = (src[0] + src[4]) << CONST_BITS;
        let tmp1 = (src[0] - src[4]) << CONST_BITS;
        let tmp10 = tmp0 + tmp3;
        let tmp13 = tmp0 - tmp3;
        let tmp11 = tmp1 + tmp2;
        let tmp12 = tmp1 - tmp2;

        let mut t0 = src[7];
        let mut t1 = src[5];
        let mut t2 = src[3];
        let mut t3 = src[1];
        let z1 = t0 + t3;
        let z2 = t1 + t2;
        let z3 = t0 + t2;
        let z4 = t1 + t3;
        let z5 = (z3 + z4) * FIX_1_175875602;
        t0 *= FIX_0_298631336;
        t1 *= FIX_2_053119869;
        t2 *= FIX_3_072711026;
        t3 *= FIX_1_501321110;
        let z1 = z1 * (-FIX_0_899976223);
        let z2 = z2 * (-FIX_2_562915447);
        let mut z3 = z3 * (-FIX_1_961570560);
        let mut z4 = z4 * (-FIX_0_390180644);
        z3 += z5;
        z4 += z5;
        t0 += z1 + z3;
        t1 += z2 + z4;
        t2 += z2 + z3;
        t3 += z1 + z4;

        let sh = CONST_BITS + PASS1_BITS + 3;
        dst[0] = range_limit(descale(tmp10 + t3, sh));
        dst[7] = range_limit(descale(tmp10 - t3, sh));
        dst[1] = range_limit(descale(tmp11 + t2, sh));
        dst[6] = range_limit(descale(tmp11 - t2, sh));
        dst[2] = range_limit(descale(tmp12 + t1, sh));
        dst[5] = range_limit(descale(tmp12 - t1, sh));
        dst[3] = range_limit(descale(tmp13 + t0, sh));
        dst[4] = range_limit(descale(tmp13 - t0, sh));
    }
}

fn decode_block_into(
    br: &mut BitReader,
    dc_tbl: &HuffTable,
    ac_tbl: &HuffTable,
    status: &mut i32,
    block: &mut [i16; 64],
) -> bool {
    block.fill(0);
    let sym = dc_tbl.decode(br).unwrap_or(0) as u32;
    let extra = sym & 0x0F;
    let value = if extra != 0 {
        let raw = br.read_bits(extra) as i32;
        sign_extend(raw, extra)
    } else {
        0
    };
    *status += value;
    block[0] = *status as i16;
    let mut coeff_index = 1usize;
    let mut dc_only = true;
    loop {
        let sym = match ac_tbl.decode(br) {
            Some(s) => s as usize,
            None => break,
        };
        let run = sym >> 4;
        let size = sym & 0x0F;
        if size == 0 {
            if run == 0x0F {
                coeff_index += 15;
                coeff_index += 1;
                if coeff_index > 0x3F {
                    break;
                }
                continue;
            }
            break;
        }
        dc_only = false;
        let raw = br.read_bits(size as u32) as i32;
        let coeff = sign_extend(raw, size as u32);
        let zi = run + coeff_index;
        if zi < 64 {
            block[ZIGZAG[zi]] = coeff as i16;
        }
        coeff_index = zi + 1;
        if coeff_index > 0x3F {
            break;
        }
    }
    dc_only
}

fn render_block(
    br: &mut BitReader,
    dc_tbl: &HuffTable,
    ac_tbl: &HuffTable,
    qtbl: &[u8; 64],
    status: &mut i32,
    out: &mut [u8],
    pitch: usize,
) {
    let mut block = [0i16; 64];
    let dc_only = decode_block_into(br, dc_tbl, ac_tbl, status, &mut block);
    if dc_only {
        let deq = block[0] as i32 * qtbl[0] as i32;
        let rounded = if deq < 0 { deq + 7 } else { deq };
        let px = clamp_u8((rounded >> 3) + 128);
        fill_8x8(out, pitch, px);
    } else {
        jpeg_idct_data(&block, qtbl, out, pitch);
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_frame_rgba(
    payload: &[u8],
    block_has_alpha: bool,
    alpha_plane: Option<&[u8]>,
    qtbl: &[[u8; 64]; 3],
    width: usize,
    height: usize,
) -> Vec<u8> {
    let t = tables();
    let mut out = vec![0u8; width * height * 4];
    let mut br = BitReader::new(payload);
    let mut uv_status = 0i32;
    let mut y_status = 0i32;
    let qt_y = &qtbl[0];
    let qt_uv = &qtbl[1];
    let mut y_block = [0u8; 256];
    let mut u_block = [0u8; 64];
    let mut v_block = [0u8; 64];
    let mut a_block = [0u8; 256];

    for by in (0..height.saturating_sub(15)).step_by(16) {
        for bx in (0..width.saturating_sub(15)).step_by(16) {
            render_block(&mut br, &t.chroma_dc, &t.chroma_ac, qt_uv, &mut uv_status, &mut u_block, 8);
            render_block(&mut br, &t.chroma_dc, &t.chroma_ac, qt_uv, &mut uv_status, &mut v_block, 8);
            render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut y_block[0..], 16);
            render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut y_block[8..], 16);
            render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut y_block[128..], 16);
            render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut y_block[136..], 16);
            if block_has_alpha {
                render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut a_block[0..], 16);
                render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut a_block[8..], 16);
                render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut a_block[128..], 16);
                render_block(&mut br, &t.luma_dc, &t.luma_ac, qt_y, &mut y_status, &mut a_block[136..], 16);
            }
            for yy in 0..16usize {
                for xx in 0..16usize {
                    let y = y_block[yy * 16 + xx] as i32;
                    let u = u_block[(yy >> 1) * 8 + (xx >> 1)] as i32;
                    let v = v_block[(yy >> 1) * 8 + (xx >> 1)] as i32;
                    let r = clamp_u8(y + ((359 * (v - 128)) >> 8));
                    let g = clamp_u8(y - ((88 * (u - 128) + 183 * (v - 128)) >> 8));
                    let b = clamp_u8(y + ((454 * (u - 128)) >> 8));
                    let a = if block_has_alpha {
                        a_block[yy * 16 + xx]
                    } else if let Some(plane) = alpha_plane {
                        plane
                            .get((by + yy) * width + (bx + xx))
                            .copied()
                            .unwrap_or(255)
                    } else {
                        255
                    };
                    let p = ((by + yy) * width + (bx + xx)) * 4;
                    if p + 4 <= out.len() {
                        out[p] = r;
                        out[p + 1] = g;
                        out[p + 2] = b;
                        out[p + 3] = a;
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// AlphaMovie native class
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FrameInfo {
    fw: usize,
    fh: usize,
    payload_off: usize,
    payload_len: usize,
    zlib_size: usize,
}

struct AlphaMovieState {
    data: Option<Rc<Vec<u8>>>,
    frames: Vec<FrameInfo>,
    qtbl: [[u8; 64]; 3],
    is_zlib: bool,
    cache: Option<(usize, Vec<u8>)>,
    bmp: Option<Vec<u8>>,
    screen_w: usize,
    screen_h: usize,
    num_of_frame: i64,
    frame: i64,
    loop_: bool,
    next_loop: bool,
    preload_samples: i64,
    left: i64,
    top: i64,
    fps_scale: f64,
    fps_rate: f64,
    is_playing: bool,
}

impl Default for AlphaMovieState {
    fn default() -> Self {
        AlphaMovieState {
            data: None,
            frames: Vec::new(),
            qtbl: [[0u8; 64]; 3],
            is_zlib: false,
            cache: None,
            bmp: None,
            screen_w: 0,
            screen_h: 0,
            num_of_frame: 0,
            frame: 0,
            loop_: false,
            next_loop: false,
            preload_samples: 0,
            left: 0,
            top: 0,
            fps_scale: 1.0,
            fps_rate: 1.0,
            is_playing: false,
        }
    }
}

impl NativeState for AlphaMovieState {}

fn rd_u16(d: &[u8], p: usize) -> Option<usize> {
    let b = d.get(p..p + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]) as usize)
}

fn rd_u32(d: &[u8], p: usize) -> Option<u32> {
    let b = d.get(p..p + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl AlphaMovieState {
    fn clear(&mut self) {
        self.frames.clear();
        self.cache = None;
        self.data = None;
        self.bmp = None;
        self.num_of_frame = 0;
    }

    fn open(&mut self, bytes: Vec<u8>) {
        self.clear();
        if bytes.len() < 40 {
            return;
        }
        let frame_cnt = rd_u32(&bytes, 20).unwrap_or(0) as usize;
        let frame_rate = rd_u32(&bytes, 28).unwrap_or(0) as f64;
        let width = rd_u16(&bytes, 32).unwrap_or(0);
        let height = rd_u16(&bytes, 34).unwrap_or(0);
        let attr = rd_u32(&bytes, 36).unwrap_or(0);
        let qtbl_hdr_size = rd_u32(&bytes, 12).unwrap_or(0) as usize;
        let is_zlib = attr == 2;
        let data = Rc::new(bytes);
        let expected = if is_zlib { 64 * 2 } else { 64 * 3 };
        if qtbl_hdr_size < 40 || qtbl_hdr_size - 40 != expected || data.len() < qtbl_hdr_size {
            return;
        }
        let mut qtbl = [[0u8; 64]; 3];
        let ntables = if is_zlib { 2 } else { 3 };
        for t in 0..ntables {
            let off = 40 + t * 64;
            qtbl[t].copy_from_slice(&data[off..off + 64]);
        }
        let mut frames = Vec::with_capacity(frame_cnt);
        let mut pos = qtbl_hdr_size;
        let header_len = if is_zlib { 24 } else { 20 };
        for _ in 0..frame_cnt {
            if pos + header_len > data.len() {
                break;
            }
            let size_of_frame = rd_u32(&data, pos + 4).unwrap_or(0) as i64;
            let fw = rd_u16(&data, pos + 16).unwrap_or(0);
            let fh = rd_u16(&data, pos + 18).unwrap_or(0);
            let zlib_size = if is_zlib {
                rd_u32(&data, pos + 20).unwrap_or(0) as usize
            } else {
                0
            };
            let payload_len = size_of_frame - if is_zlib { 16 } else { 12 };
            if payload_len < 0 {
                break;
            }
            let payload_off = pos + header_len;
            if fw == 0 || fh == 0 {
                frames.push(FrameInfo {
                    fw,
                    fh,
                    payload_off,
                    payload_len: 0,
                    zlib_size: 0,
                });
                pos = payload_off;
                continue;
            }
            let payload_len = payload_len as usize;
            if payload_off + payload_len > data.len() {
                break;
            }
            frames.push(FrameInfo {
                fw,
                fh,
                payload_off,
                payload_len,
                zlib_size,
            });
            pos = payload_off + payload_len;
        }
        self.data = Some(data);
        self.frames = frames;
        self.qtbl = qtbl;
        self.is_zlib = is_zlib;
        self.num_of_frame = frame_cnt as i64;
        self.fps_rate = frame_rate;
        self.screen_w = width;
        self.screen_h = height;
        self.bmp = Some(vec![0u8; width * height * 4]);
        self.frame = 0;
        self.cache = None;
    }

    fn decode_frame_at(&mut self, idx: usize) -> Option<&[u8]> {
        if let Some((ci, _)) = &self.cache {
            if *ci == idx {
                return self.cache.as_ref().map(|(_, v)| v.as_slice());
            }
        }
        let info = self.frames.get(idx)?.clone();
        if info.fw == 0 || info.fh == 0 {
            return None;
        }
        let data = self.data.as_ref()?.clone();
        let payload = data.get(info.payload_off..info.payload_off + info.payload_len)?;
        let rgba = if self.is_zlib {
            if info.zlib_size > payload.len() {
                return None;
            }
            let comp = &payload[..info.zlib_size];
            let mut alpha = Vec::new();
            let mut dec = ZlibDecoder::new(comp);
            if dec.read_to_end(&mut alpha).is_err() {
                return None;
            }
            let need = info.fw * info.fh;
            if alpha.len() < need {
                alpha.resize(need, 0);
            } else {
                alpha.truncate(need);
            }
            let yuv = &payload[info.zlib_size..];
            decode_frame_rgba(yuv, false, Some(&alpha), &self.qtbl, info.fw, info.fh)
        } else {
            decode_frame_rgba(payload, true, None, &self.qtbl, info.fw, info.fh)
        };
        self.cache = Some((idx, rgba));
        self.cache.as_ref().map(|(_, v)| v.as_slice())
    }

    fn update_bitmap(&mut self, frame_idx: usize) {
        let sw = self.screen_w;
        let sh = self.screen_h;
        if sw == 0 || sh == 0 {
            return;
        }
        let Some((fw, fh)) = self.frames.get(frame_idx).map(|f| (f.fw, f.fh)) else {
            return;
        };
        if fw == 0 || fh == 0 {
            return;
        }
        let left = self.left;
        let top = self.top;
        // Decode first (borrows self mutably), then copy out of the cache.
        if self.decode_frame_at(frame_idx).is_none() {
            return;
        }
        let Some(bmp) = self.bmp.as_mut() else {
            return;
        };
        let Some((_, rgba)) = self.cache.as_ref() else {
            return;
        };
        for y in 0..fh {
            let dy = top + y as i64;
            if dy < 0 || dy >= sh as i64 {
                continue;
            }
            for x in 0..fw {
                let dx = left + x as i64;
                if dx < 0 || dx >= sw as i64 {
                    continue;
                }
                let sp = (y * fw + x) * 4;
                let dp = (dy as usize * sw + dx as usize) * 4;
                if sp + 4 <= rgba.len() && dp + 4 <= bmp.len() {
                    bmp[dp..dp + 4].copy_from_slice(&rgba[sp..sp + 4]);
                }
            }
        }
    }
}

fn am_state(vm: &Vm, this: ObjId) -> Result<&AlphaMovieState, TjsThrow> {
    vm.native_state::<AlphaMovieState>(this)
}

fn am_state_mut(vm: &mut Vm, this: ObjId) -> Result<&mut AlphaMovieState, TjsThrow> {
    vm.native_state_mut::<AlphaMovieState>(this)
}

fn am_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn am_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = match args.first() {
        Some(Value::String(s)) => s.to_string(),
        _ => String::new(),
    };
    let bytes = krkr_core::main::plugin::storage_read_vm(vm, &name);
    if let Some(bytes) = bytes {
        am_state_mut(vm, this)?.open(bytes);
    }
    Ok(Value::Void)
}

fn am_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    am_state_mut(vm, this)?.clear();
    Ok(Value::Void)
}

fn am_is_playing(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(am_state(vm, this)?.is_playing))
}

fn am_play(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    am_state_mut(vm, this)?.is_playing = true;
    Ok(Value::Void)
}

fn am_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = am_state_mut(vm, this)?;
    st.clear();
    st.is_playing = false;
    st.frame = 0;
    Ok(Value::Void)
}

fn am_set_position(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = match args.first() {
        Some(Value::Integer(i)) => *i,
        Some(Value::Real(r)) => *r as i64,
        _ => 0,
    };
    let y = match args.get(1) {
        Some(Value::Integer(i)) => *i,
        Some(Value::Real(r)) => *r as i64,
        _ => 0,
    };
    let st = am_state_mut(vm, this)?;
    st.left = x;
    st.top = y;
    Ok(Value::Void)
}

fn am_set_next_movie_file(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn am_show_next_image(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let layer_id = args.first().and_then(|v| v.as_object());
    if let Some(lid) = layer_id {
        if vm.native_state::<LayerState>(lid).is_err() {
            return Err(TjsThrow::error("Specify a Layer object"));
        }
    }
    let (frame_no, sw, sh, bmp) = {
        let st = am_state_mut(vm, this)?;
        if st.frames.is_empty() || st.bmp.is_none() {
            return Ok(Value::Integer(st.frame));
        }
        st.frame += 1;
        if st.frame as usize > st.frames.len() {
            st.frame = 1;
        }
        if st.frame < 1 {
            st.frame = 1;
        }
        let idx = (st.frame - 1) as usize;
        st.update_bitmap(idx);
        (
            st.frame,
            st.screen_w,
            st.screen_h,
            st.bmp.clone().unwrap_or_default(),
        )
    };
    if let Some(lid) = layer_id {
        if sw > 0 && sh > 0 && bmp.len() == sw * sh * 4 {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(lid) {
                if ls.image_width != sw as i64 || ls.image_height != sh as i64 {
                    ls.resize_image(sw as i64, sh as i64);
                }
                if ls.width != sw as i64 || ls.height != sh as i64 {
                    ls.apply_set_size(sw as i64, sh as i64);
                }
                ls.pixels = bmp;
                ls.image_width = sw as i64;
                ls.image_height = sh as i64;
                ls.touch_image();
            }
        }
    }
    Ok(Value::Integer(frame_no))
}

fn val_i64(v: &Value) -> i64 {
    match v {
        Value::Integer(i) => *i,
        Value::Real(r) => *r as i64,
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}
fn val_f64(v: &Value) -> f64 {
    match v {
        Value::Integer(i) => *i as f64,
        Value::Real(r) => *r,
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}
fn am_get_num_of_frame(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.num_of_frame))
}
fn am_set_num_of_frame(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.num_of_frame = val_i64(&v);
    Ok(())
}
fn am_get_frame(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.frame))
}
fn am_set_frame(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.frame = val_i64(&v);
    Ok(())
}
fn am_get_loop(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(am_state(vm, this)?.loop_))
}
fn am_set_loop(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.loop_ = tjs2::ops::truthy(&v);
    Ok(())
}
fn am_get_next_loop(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(am_state(vm, this)?.next_loop))
}
fn am_set_next_loop(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.next_loop = tjs2::ops::truthy(&v);
    Ok(())
}
fn am_get_preload(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.preload_samples))
}
fn am_set_preload(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.preload_samples = val_i64(&v);
    Ok(())
}
fn am_get_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.left))
}
fn am_set_left(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.left = val_i64(&v);
    Ok(())
}
fn am_get_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.top))
}
fn am_set_top(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.top = val_i64(&v);
    Ok(())
}
fn am_get_sw(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.screen_w as i64))
}
fn am_set_sw(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.screen_w = val_i64(&v).max(0) as usize;
    Ok(())
}
fn am_get_sh(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(am_state(vm, this)?.screen_h as i64))
}
fn am_set_sh(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.screen_h = val_i64(&v).max(0) as usize;
    Ok(())
}
fn am_get_fps_scale(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(am_state(vm, this)?.fps_scale))
}
fn am_set_fps_scale(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.fps_scale = val_f64(&v);
    Ok(())
}
fn am_get_fps_rate(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(am_state(vm, this)?.fps_rate))
}
fn am_set_fps_rate(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    am_state_mut(vm, this)?.fps_rate = val_f64(&v);
    Ok(())
}

native_class! {
    class AlphaMovieClass: ALPHAMOVIE_CLASS {
        name: "AlphaMovie";
        state: AlphaMovieState;
        construct: am_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "open" => am_open),
            (method "clear" => am_clear),
            (method "showNextImage" => am_show_next_image),
            (method "isPlaying" => am_is_playing),
            (method "play" => am_play),
            (method "stop" => am_stop),
            (method "setPosition" => am_set_position),
            (method "setNextMovieFile" => am_set_next_movie_file),
            (getter "numOfFrame" => am_get_num_of_frame),
            (setter "numOfFrame" => am_set_num_of_frame),
            (getter "frame" => am_get_frame),
            (setter "frame" => am_set_frame),
            (getter "loop" => am_get_loop),
            (setter "loop" => am_set_loop),
            (getter "nextLoop" => am_get_next_loop),
            (setter "nextLoop" => am_set_next_loop),
            (getter "preloadSamples" => am_get_preload),
            (setter "preloadSamples" => am_set_preload),
            (getter "left" => am_get_left),
            (setter "left" => am_set_left),
            (getter "top" => am_get_top),
            (setter "top" => am_set_top),
            (getter "screenWidth" => am_get_sw),
            (setter "screenWidth" => am_set_sw),
            (getter "screenHeight" => am_get_sh),
            (setter "screenHeight" => am_set_sh),
            (getter "FPSScale" => am_get_fps_scale),
            (setter "FPSScale" => am_set_fps_scale),
            (getter "FPSRate" => am_get_fps_rate),
            (setter "FPSRate" => am_set_fps_rate),
        }
    }
}

fn register_alphamovie(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&ALPHAMOVIE_CLASS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "AlphaMovie.dll",
    register: register_alphamovie,
    unregister: None,
};
