//! BC7/BPTC decoder (port of `engine/common/emote/bc7decomp.cpp`).
//! Pure safe Rust, zero dependencies.

#![allow(non_upper_case_globals)]

const WEIGHTS2: [u8; 4] = [
    0, 21, 43, 64,
];

const WEIGHTS3: [u8; 8] = [
    0, 9, 18, 27, 37, 46, 55, 64,
];

const WEIGHTS4: [u8; 16] = [
    0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64,
];

const PARTITION2: [u8; 1024] = [
    0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1,
    0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1,
    0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1,
    0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 1,
    0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1,
    0, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1,
    0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1,
    0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1,
    0, 1, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0,
    0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0,
    0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0,
    0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1,
    0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0,
    0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0,
    0, 0, 1, 1, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 0, 0,
    0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0,
    0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0,
    0, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0,
    0, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0,
    0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1,
    0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1,
    0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0,
    0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0,
    0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0,
    0, 1, 0, 1, 0, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0,
    0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 0, 1,
    0, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0, 0, 1, 0, 1,
    0, 1, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 0,
    0, 0, 0, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0,
    0, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1, 0, 0,
    0, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0,
    0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0, 1, 1, 0,
    0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 1, 1,
    0, 1, 1, 0, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 1,
    0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0,
    0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0,
    0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0,
    0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0,
    0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1,
    0, 0, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1,
    0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0,
    0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0, 0, 1, 1, 0,
    0, 1, 1, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 1,
    0, 1, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1,
    0, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 1,
    0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1,
    0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1,
    0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0,
    0, 0, 1, 0, 0, 0, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0,
    0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1,
];

const PARTITION3: [u8; 1024] = [
    0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 1, 2, 2, 2, 2,
    0, 0, 0, 1, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 2, 1,
    0, 0, 0, 0, 2, 0, 0, 1, 2, 2, 1, 1, 2, 2, 1, 1,
    0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 1, 1, 0, 1, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2,
    0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 2, 2,
    0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2,
    0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2,
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2,
    0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2,
    0, 1, 1, 2, 0, 1, 1, 2, 0, 1, 1, 2, 0, 1, 1, 2,
    0, 1, 2, 2, 0, 1, 2, 2, 0, 1, 2, 2, 0, 1, 2, 2,
    0, 0, 1, 1, 0, 1, 1, 2, 1, 1, 2, 2, 1, 2, 2, 2,
    0, 0, 1, 1, 2, 0, 0, 1, 2, 2, 0, 0, 2, 2, 2, 0,
    0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 2, 1, 1, 2, 2,
    0, 1, 1, 1, 0, 0, 1, 1, 2, 0, 0, 1, 2, 2, 0, 0,
    0, 0, 0, 0, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2,
    0, 0, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 1, 1,
    0, 1, 1, 1, 0, 1, 1, 1, 0, 2, 2, 2, 0, 2, 2, 2,
    0, 0, 0, 1, 0, 0, 0, 1, 2, 2, 2, 1, 2, 2, 2, 1,
    0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 2, 2, 0, 1, 2, 2,
    0, 0, 0, 0, 1, 1, 0, 0, 2, 2, 1, 0, 2, 2, 1, 0,
    0, 1, 2, 2, 0, 1, 2, 2, 0, 0, 1, 1, 0, 0, 0, 0,
    0, 0, 1, 2, 0, 0, 1, 2, 1, 1, 2, 2, 2, 2, 2, 2,
    0, 1, 1, 0, 1, 2, 2, 1, 1, 2, 2, 1, 0, 1, 1, 0,
    0, 0, 0, 0, 0, 1, 1, 0, 1, 2, 2, 1, 1, 2, 2, 1,
    0, 0, 2, 2, 1, 1, 0, 2, 1, 1, 0, 2, 0, 0, 2, 2,
    0, 1, 1, 0, 0, 1, 1, 0, 2, 0, 0, 2, 2, 2, 2, 2,
    0, 0, 1, 1, 0, 1, 2, 2, 0, 1, 2, 2, 0, 0, 1, 1,
    0, 0, 0, 0, 2, 0, 0, 0, 2, 2, 1, 1, 2, 2, 2, 1,
    0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 2, 2, 2,
    0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 1, 2, 0, 0, 1, 1,
    0, 0, 1, 1, 0, 0, 1, 2, 0, 0, 2, 2, 0, 2, 2, 2,
    0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0, 0, 1, 2, 0,
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0,
    0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0,
    0, 1, 2, 0, 2, 0, 1, 2, 1, 2, 0, 1, 0, 1, 2, 0,
    0, 0, 1, 1, 2, 2, 0, 0, 1, 1, 2, 2, 0, 0, 1, 1,
    0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0, 1, 1,
    0, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2,
    0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 2, 1, 2, 1, 2, 1,
    0, 0, 2, 2, 1, 1, 2, 2, 0, 0, 2, 2, 1, 1, 2, 2,
    0, 0, 2, 2, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 1, 1,
    0, 2, 2, 0, 1, 2, 2, 1, 0, 2, 2, 0, 1, 2, 2, 1,
    0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 0, 1, 0, 1,
    0, 0, 0, 0, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1,
    0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 2,
    0, 2, 2, 2, 0, 1, 1, 1, 0, 2, 2, 2, 0, 1, 1, 1,
    0, 0, 0, 2, 1, 1, 1, 2, 0, 0, 0, 2, 1, 1, 1, 2,
    0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 2,
    0, 2, 2, 2, 0, 1, 1, 1, 0, 1, 1, 1, 0, 2, 2, 2,
    0, 0, 0, 2, 1, 1, 1, 2, 1, 1, 1, 2, 0, 0, 0, 2,
    0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 2,
    0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2, 2, 1, 1, 2,
    0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 2, 2, 2, 2, 2,
    0, 0, 2, 2, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 2, 2,
    0, 0, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2, 0, 0, 2, 2,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2,
    0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1,
    0, 2, 2, 2, 1, 2, 2, 2, 0, 2, 2, 2, 1, 2, 2, 2,
    0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    0, 1, 1, 1, 2, 0, 1, 1, 2, 2, 0, 1, 2, 2, 2, 0,
];

const ANCHOR2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
    15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6,
    6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const ANCHOR3_1: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3,
    3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5, 15, 15,
    8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15,
    3, 15, 5, 5, 5, 8, 5, 10, 5, 10, 8, 13, 15, 12, 3, 3,
];

const ANCHOR3_2: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8,
    15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6, 10, 15, 15, 10, 8,
    15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8,
    15, 3, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

struct BitReader {
    lo: u64,
    hi: u64,
    pos: i32,
}

impl BitReader {
    fn new(block: &[u8; 16]) -> Self {
        let mut lo = 0u64;
        let mut hi = 0u64;
        for i in 0..8 {
            lo |= (block[i] as u64) << (8 * i);
            hi |= (block[8 + i] as u64) << (8 * i);
        }
        BitReader { lo, hi, pos: 0 }
    }
    fn skip(&mut self, bits: i32) {
        self.pos += bits;
    }
    fn get(&mut self, bits: i32) -> u32 {
        if bits <= 0 {
            return 0;
        }
        let mask = (1u32 << bits) - 1;
        let v: u32;
        if self.pos < 64 {
            let mut t = (self.lo >> self.pos) as u32;
            if self.pos + bits > 64 {
                t |= (self.hi << (64 - self.pos)) as u32;
            }
            v = t;
        } else {
            v = (self.hi >> (self.pos - 64)) as u32;
        }
        self.pos += bits;
        v & mask
    }
}

fn unquant(v: u32, bits: i32) -> u32 {
    ((v << (8 - bits)) | (v >> (2 * bits - 8))) & 0xFF
}
fn unquant_p(v: u32, pbit: u32, bits: i32) -> u32 {
    unquant((v << 1) | pbit, bits + 1)
}
fn interp(a: u32, b: u32, w: u32) -> u32 {
    (a * (64 - w) + b * w + 32) >> 6
}

fn decode_mode02(br: &mut BitReader, mode0: bool, out: &mut [u8; 64]) {
    let part = br.get(if mode0 { 4 } else { 6 }) as usize;
    let ep_bits = if mode0 { 4 } else { 5 };
    let mut ep = [[0u8; 4]; 6];
    for c in 0..3 {
        for e in 0..6 {
            ep[e][c] = br.get(ep_bits) as u8;
        }
    }
    if mode0 {
        let mut pb = [0u8; 6];
        for e in 0..6 {
            pb[e] = br.get(1) as u8;
        }
        for c in 0..3 {
            for e in 0..6 {
                ep[e][c] = unquant_p(ep[e][c] as u32, pb[e] as u32, ep_bits) as u8;
            }
        }
    } else {
        for c in 0..3 {
            for e in 0..6 {
                ep[e][c] = unquant(ep[e][c] as u32, ep_bits) as u8;
            }
        }
    }
    for e in 0..6 {
        ep[e][3] = 255;
    }
    let wbits = if mode0 { 3 } else { 2 };
    let wvals = 1 << wbits;
    let wt: &[u8] = if mode0 { &WEIGHTS3 } else { &WEIGHTS2 };
    let mut palette = [[[0u8; 4]; 8]; 3];
    for s in 0..3 {
        for w in 0..wvals {
            for c in 0..3 {
                palette[s][w][c] =
                    interp(ep[s * 2][c] as u32, ep[s * 2 + 1][c] as u32, wt[w] as u32) as u8;
            }
            palette[s][w][3] = 255;
        }
    }
    let part3 = &PARTITION3[part * 16..part * 16 + 16];
    let anchor1 = ANCHOR3_1[part] as i32;
    let anchor2 = ANCHOR3_2[part] as i32;
    for i in 0..16 {
        let bits = if i == 0 || i as i32 == anchor1 || i as i32 == anchor2 {
            wbits - 1
        } else {
            wbits
        };
        let idx = br.get(bits) as usize;
        out[i * 4..i * 4 + 4].copy_from_slice(&palette[part3[i] as usize][idx]);
    }
}

fn decode_mode137(br: &mut BitReader, mode: i32, out: &mut [u8; 64]) {
    let m1 = mode == 1;
    let m7 = mode == 7;
    let comps = if m7 { 4 } else { 3 };
    let ep_bits = if m1 { 6 } else if m7 { 5 } else { 7 };
    let part = br.get(6) as usize;
    let mut ep = [[0u8; 4]; 4];
    for c in 0..comps {
        for e in 0..4 {
            ep[e][c] = br.get(ep_bits) as u8;
        }
    }
    let mut pb = [0u8; 4];
    if m1 {
        pb[0] = br.get(1) as u8;
        pb[1] = br.get(1) as u8;
    } else {
        for e in 0..4 {
            pb[e] = br.get(1) as u8;
        }
    }
    for c in 0..comps {
        for e in 0..4 {
            ep[e][c] = if m1 {
                unquant_p(ep[e][c] as u32, pb[e >> 1] as u32, ep_bits) as u8
            } else {
                unquant_p(ep[e][c] as u32, pb[e] as u32, ep_bits) as u8
            };
        }
    }
    if comps == 3 {
        for e in 0..4 {
            ep[e][3] = 255;
        }
    }
    let wbits = if m1 { 3 } else { 2 };
    let wvals = 1 << wbits;
    let wt: &[u8] = if m1 { &WEIGHTS3 } else { &WEIGHTS2 };
    let mut palette = [[[0u8; 4]; 8]; 2];
    for s in 0..2 {
        for w in 0..wvals {
            for c in 0..comps {
                palette[s][w][c] =
                    interp(ep[s * 2][c] as u32, ep[s * 2 + 1][c] as u32, wt[w] as u32) as u8;
            }
            if comps == 3 {
                palette[s][w][3] = 255;
            }
        }
    }
    let part2 = &PARTITION2[part * 16..part * 16 + 16];
    let anchor1 = ANCHOR2[part] as i32;
    for i in 0..16 {
        let bits = if i == 0 || i as i32 == anchor1 {
            wbits - 1
        } else {
            wbits
        };
        let idx = br.get(bits) as usize;
        out[i * 4..i * 4 + 4].copy_from_slice(&palette[part2[i] as usize][idx]);
    }
}

fn decode_mode45(br: &mut BitReader, mode: i32, out: &mut [u8; 64]) {
    let rot = br.get(2) as usize;
    let idx_sel = if mode == 4 { br.get(1) as i32 } else { 0 };
    let color_bits = if mode == 4 { 5 } else { 7 };
    let alpha_bits = if mode == 4 { 6 } else { 8 };
    let mut ep = [[0u8; 4]; 2];
    for c in 0..4 {
        for e in 0..2 {
            ep[e][c] = br.get(if c == 3 { alpha_bits } else { color_bits }) as u8;
        }
    }
    for c in 0..4 {
        for e in 0..2 {
            ep[e][c] = unquant(ep[e][c] as u32, if c == 3 { alpha_bits } else { color_bits }) as u8;
        }
    }
    let cbits = if mode == 4 {
        if idx_sel != 0 {
            3
        } else {
            2
        }
    } else {
        2
    };
    let abits = if mode == 4 {
        if idx_sel != 0 {
            2
        } else {
            3
        }
    } else {
        2
    };
    let mut cidx = [0u8; 16];
    let mut aidx = [0u8; 16];
    let idx_sel_bool = mode == 4 && idx_sel != 0;
    let (fbits, sbits) = if idx_sel_bool {
        (abits, cbits)
    } else {
        (cbits, abits)
    };
    let mut first = [0u8; 16];
    let mut second = [0u8; 16];
    for i in 0..16 {
        first[i] = br.get(if i == 0 { fbits - 1 } else { fbits }) as u8;
    }
    for i in 0..16 {
        second[i] = br.get(if i == 0 { sbits - 1 } else { sbits }) as u8;
    }
    if idx_sel_bool {
        aidx = first;
        cidx = second;
    } else {
        cidx = first;
        aidx = second;
    }
    let cw: &[u8] = if cbits == 3 { &WEIGHTS3 } else { &WEIGHTS2 };
    let aw: &[u8] = if abits == 3 { &WEIGHTS3 } else { &WEIGHTS2 };
    let mut cpal = [[0u8; 3]; 8];
    let mut apal = [0u8; 8];
    let cvals = 1 << cbits;
    let avals = 1 << abits;
    for w in 0..cvals {
        for c in 0..3 {
            cpal[w][c] = interp(ep[0][c] as u32, ep[1][c] as u32, cw[w] as u32) as u8;
        }
    }
    for w in 0..avals {
        apal[w] = interp(ep[0][3] as u32, ep[1][3] as u32, aw[w] as u32) as u8;
    }
    for i in 0..16 {
        let px = &mut out[i * 4..i * 4 + 4];
        px[0] = cpal[cidx[i] as usize][0];
        px[1] = cpal[cidx[i] as usize][1];
        px[2] = cpal[cidx[i] as usize][2];
        px[3] = apal[aidx[i] as usize];
        if rot >= 1 {
            px.swap(3, rot - 1);
        }
    }
}

fn decode_mode6(br: &mut BitReader, out: &mut [u8; 64]) {
    let mut ep = [[0u8; 4]; 2];
    for c in 0..4 {
        for e in 0..2 {
            ep[e][c] = br.get(7) as u8;
        }
    }
    let p0 = br.get(1);
    let p1 = br.get(1);
    for c in 0..4 {
        ep[0][c] = unquant_p(ep[0][c] as u32, p0, 7) as u8;
        ep[1][c] = unquant_p(ep[1][c] as u32, p1, 7) as u8;
    }
    let mut palette = [[0u8; 4]; 16];
    for w in 0..16 {
        for c in 0..4 {
            palette[w][c] = interp(ep[0][c] as u32, ep[1][c] as u32, WEIGHTS4[w] as u32) as u8;
        }
    }
    for i in 0..16 {
        let bits = if i == 0 { 3 } else { 4 };
        let idx = br.get(bits) as usize;
        out[i * 4..i * 4 + 4].copy_from_slice(&palette[idx]);
    }
}

/// Decode one 16-byte BC7 block into 16 RGBA texels (4x4 row-major).
/// Reserved mode 8 blocks produce all-zero output and return false.
pub fn bc7_decode_block(block: &[u8; 16], out_rgba: &mut [u8; 64]) -> bool {
    let first = block[0];
    if first == 0 {
        out_rgba.fill(0);
        return false;
    }
    let mut mode = 0;
    while (first & (1u8 << mode)) == 0 {
        mode += 1;
    }
    let mut br = BitReader::new(block);
    br.skip(mode as i32 + 1);
    match mode {
        0 => decode_mode02(&mut br, true, out_rgba),
        1 => decode_mode137(&mut br, 1, out_rgba),
        2 => decode_mode02(&mut br, false, out_rgba),
        3 => decode_mode137(&mut br, 3, out_rgba),
        4 => decode_mode45(&mut br, 4, out_rgba),
        5 => decode_mode45(&mut br, 5, out_rgba),
        6 => decode_mode6(&mut br, out_rgba),
        _ => decode_mode137(&mut br, 7, out_rgba),
    }
    true
}

/// Decode a whole BC7 image into RGBA (width/height must be multiples of 4).
pub fn bc7_decode_image(src: &[u8], width: i32, height: i32) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 || (width & 3) != 0 || (height & 3) != 0 {
        return None;
    }
    let bw = (width / 4) as usize;
    let bh = (height / 4) as usize;
    if src.len() / 16 < bw * bh {
        return None;
    }
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 16;
            let mut block = [0u8; 16];
            block.copy_from_slice(&src[off..off + 16]);
            let mut px = [0u8; 64];
            bc7_decode_block(&block, &mut px);
            for ty in 0..4 {
                let dst = ((by * 4 + ty) * width as usize + bx * 4) * 4;
                out[dst..dst + 16].copy_from_slice(&px[ty * 16..ty * 16 + 16]);
            }
        }
    }
    Some(out)
}
