//! `book` transition handler, ported from `plugins/extNagano/book.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    copy_src_row, crt_rand, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct BookHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    dir: i32,
}

#[inline]
fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

#[inline]
fn darken(c: u32, f: u32) -> u32 {
    let t = c & 0x0000_00ff;
    let mut r = t.wrapping_sub(t.wrapping_mul(f) >> 8) & 0x0000_00ff;
    let t = c & 0x0000_ff00;
    r |= t.wrapping_sub(t.wrapping_mul(f) >> 8) & 0x0000_ff00;
    let t = c & 0x00ff_0000;
    r |= t.wrapping_sub(t.wrapping_mul(f) >> 8) & 0x00ff_0000;
    r | (c & 0xff00_0000)
}

#[inline]
fn lighten(c: u32, f: u32) -> u32 {
    let t = c & 0x0000_00ff;
    let mut r = (((0x0000_00ffu32.wrapping_sub(t)).wrapping_mul(f) >> 8).wrapping_add(t))
        & 0x0000_00ff;
    let t = c & 0x0000_ff00;
    r |= (((0x0000_ff00u32.wrapping_sub(t)).wrapping_mul(f) >> 8).wrapping_add(t))
        & 0x0000_ff00;
    let t = c & 0x00ff_0000;
    r |= (((0x00ff_0000u32.wrapping_sub(t)).wrapping_mul(f) >> 8).wrapping_add(t))
        & 0x00ff_0000;
    r | (c & 0xff00_0000)
}

#[inline]
fn blend_alpha(a: u32, b: u32, alpha: u32) -> u32 {
    let ta = a & 0x0000_00ff;
    let tb = b & 0x0000_00ff;
    let mut r = tb
        .wrapping_sub(ta)
        .wrapping_mul(alpha)
        .wrapping_shr(8)
        .wrapping_add(ta)
        & 0x0000_00ff;
    let ta = a & 0x0000_ff00;
    let tb = b & 0x0000_ff00;
    r |= tb
        .wrapping_sub(ta)
        .wrapping_mul(alpha)
        .wrapping_shr(8)
        .wrapping_add(ta)
        & 0x0000_ff00;
    let ta = a & 0x00ff_0000;
    let tb = b & 0x00ff_0000;
    r |= tb
        .wrapping_sub(ta)
        .wrapping_mul(alpha)
        .wrapping_shr(8)
        .wrapping_add(ta)
        & 0x00ff_0000;
    r
}

impl TransitionHandler for BookHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let cur_time = f.elapsed_ms.max(0).min(time) as u64;
        let half = (width / 2) as u64;
        let mut v = half * cur_time;
        v = v * cur_time;
        v = v / time as u64;
        v = v / time as u64;
        let phase = if v < half { v as i32 } else { width / 2 };

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        if phase == 0 || phase == width / 2 {
            let (src, sw, sh) = if phase == 0 {
                (src1, s1w, s1h)
            } else {
                (src2, s2w, s2h)
            };
            for y in 0..h {
                if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                    copy_src_row(px_row(src, sw, sh, y as i64), out_row, w);
                }
            }
            return;
        }

        let p = phase;
        let w_i = width;
        let minp = p.min(16);
        let a = (((((w_i / 2) - p) as i64) << 16) / w_i as i64 / 2).max(0);
        let q = ((a as f64).sqrt() + 0.5) as i32;
        let hg = q / 2;

        if self.dir == 0 {
            let b1 = clamp_i(w_i - 2 * p - minp, 0, w_i);
            let b2 = clamp_i(w_i - 2 * p, 0, w_i);
            let b3 = clamp_i(w_i - (3 * p) / 2, 0, w_i);
            let b4 = clamp_i(w_i - p, 0, w_i);
            for y in 0..h {
                let row1 = px_row(src1, s1w, s1h, y as i64);
                let row2 = px_row(src2, s2w, s2h, y as i64);
                let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                    continue;
                };
                for c in 0..w_i {
                    let s1 = row_get(row1, c as i64);
                    let v = if c < b1 {
                        s1
                    } else if c < b2 {
                        let mut ff = if minp > 0 {
                            (((c - b2 + minp) * q) / minp) / 2
                        } else {
                            0
                        };
                        if ff < 0 {
                            ff = 0;
                        }
                        darken(s1, ff as u32)
                    } else if c < b3 {
                        let mut ff = ((b3 - c) * q * 2) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let sc = c + (2 * p - w_i);
                        let s2 = if sc >= 0 && sc < w_i {
                            row_get(row2, sc as i64)
                        } else {
                            0
                        };
                        let aa = darken(s1, hg as u32);
                        let bb = lighten(s2, ff as u32);
                        blend_alpha(aa, bb, s2 >> 24) | (s1 & 0xff00_0000)
                    } else if c < b4 {
                        let mut ff = (((c - b4) * 2 + p) * q) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let sc = c + (p - w_i + p);
                        let s2 = if sc >= 0 && sc < w_i {
                            row_get(row2, sc as i64)
                        } else {
                            0
                        };
                        let aa = darken(s1, hg as u32);
                        let bb = darken(s2, ff as u32);
                        blend_alpha(aa, bb, s2 >> 24) | (s1 & 0xff00_0000)
                    } else {
                        let mut ff = ((w_i - c) * q) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let s2c = row_get(row2, c as i64);
                        darken(s2c, ff as u32)
                    };
                    row_put(out_row, c as usize, v);
                }
            }
        } else {
            let b1 = clamp_i(p, 0, w_i);
            let b2 = clamp_i((3 * p) / 2, 0, w_i);
            let b3 = clamp_i(2 * p, 0, w_i);
            let b4 = clamp_i(2 * p + minp, 0, w_i);
            for y in 0..h {
                let row1 = px_row(src1, s1w, s1h, y as i64);
                let row2 = px_row(src2, s2w, s2h, y as i64);
                let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                    continue;
                };
                for c in 0..w_i {
                    let s1 = row_get(row1, c as i64);
                    let v = if c < b1 {
                        let mut ff = ((b1 - c) * q) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let s2c = row_get(row2, c as i64);
                        darken(s2c, ff as u32)
                    } else if c < b2 {
                        let mut ff = ((b2 - c) * q * 2) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let sc = c + (w_i - 2 * p);
                        let s2 = if sc >= 0 && sc < w_i {
                            row_get(row2, sc as i64)
                        } else {
                            0
                        };
                        let aa = darken(s1, hg as u32);
                        let bb = darken(s2, ff as u32);
                        blend_alpha(aa, bb, s2 >> 24) | (s1 & 0xff00_0000)
                    } else if c < b3 {
                        let mut ff = ((p / 2 + (c - b3) * 2) * q) / p;
                        if ff < 0 {
                            ff = 0;
                        }
                        let sc = c + (w_i - 2 * p);
                        let s2 = if sc >= 0 && sc < w_i {
                            row_get(row2, sc as i64)
                        } else {
                            0
                        };
                        let aa = darken(s1, hg as u32);
                        let bb = lighten(s2, ff as u32);
                        blend_alpha(aa, bb, s2 >> 24) | (s1 & 0xff00_0000)
                    } else if c < b4 {
                        let mut ff = if minp > 0 {
                            (((b4 - c) * q) / minp) / 2
                        } else {
                            0
                        };
                        if ff < 0 {
                            ff = 0;
                        }
                        darken(s1, ff as u32)
                    } else {
                        s1
                    };
                    row_put(out_row, c as usize, v);
                }
            }
        }
    }
}

pub struct BookProvider;

impl TransitionProvider for BookProvider {
    fn name(&self) -> &'static str {
        "book"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        if req.width != req.src_width || req.height != req.src_height {
            return Err(TjsThrow::error(START_FAILED));
        }
        let mut time = option_number(vm, req.options, "time")
            .ok_or_else(|| TjsThrow::error(START_FAILED))?;
        if time < 2 {
            time = 2;
        }
        let mut dir = option_number(vm, req.options, "dir").unwrap_or(-1) as i32;
        if dir == -1 {
            dir = crt_rand() & 1;
        }
        if dir != 1 {
            dir = 0;
        }
        Ok(TransitionSetup {
            handler: Box::new(BookHandler {
                time_ms: time,
                width: req.width as i32,
                height: req.height as i32,
                dir,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
