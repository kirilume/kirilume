//! `flutter` transition handler, ported from `plugins/extNagano/flutter.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    blend_packed, copy_src_row, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct FlutterHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    slip: i32,
    alpha: i32,
    back_color: u32,
    back_alpha: i32,
    back_buf: Vec<u32>,
    back_built: bool,
    call_state: u8,
    second_raw_elapsed: i64,
}

impl FlutterHandler {
    fn build_back(&mut self, src1: &[u8], sw: usize, sh: usize) {
        let w = self.width.max(0) as usize;
        let h = self.height.max(0) as usize;
        if w == 0 || h == 0 {
            return;
        }
        for y in 0..h {
            let row = px_row(src1, sw, sh, y as i64);
            let col_base = h - 1 - y;
            for x in 0..w {
                let px = row_get(row, x as i64);
                self.back_buf[x * h + col_base] =
                    blend_packed(px, self.back_color, self.back_alpha);
            }
        }
    }

    fn effective_elapsed(&mut self, raw_elapsed: i64) -> i64 {
        let raw = raw_elapsed.max(0);
        match self.call_state {
            0 => {
                self.call_state = 1;
                0
            }
            1 => {
                self.call_state = 2;
                self.second_raw_elapsed = raw;
                1
            }
            _ => (raw - self.second_raw_elapsed + 1).max(0),
        }
    }
}

impl TransitionHandler for FlutterHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let raw_elapsed = f.elapsed_ms;
        let elapsed = self.effective_elapsed(raw_elapsed).min(time);

        let l = width as i64 + height as i64;
        let el = elapsed as u64;
        let t = (((l as u64 * el) * el) / time as u64) / time as u64;
        let phase = (t as i64 as i32).min(l as i32);
        let sl = self.slip as i64;
        let s = ((((sl as u64 * el) * el) * el) / time as u64) / time as u64 / time as u64;
        let cur_slip = s as i32;

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        if phase == 0 {
            if !self.back_built {
                self.back_built = true;
                self.build_back(src1, s1w, s1h);
            }
            for y in 0..h {
                if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                    copy_src_row(px_row(src1, s1w, s1h, y as i64), out_row, w);
                }
            }
            return;
        }
        if phase == width + height {
            for y in 0..h {
                if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                    copy_src_row(px_row(src2, s2w, s2h, y as i64), out_row, w);
                }
            }
            return;
        }

        let cs = cur_slip;
        let base = height - phase - cs;
        let fold_mid = base + 8;
        let fold_end = fold_mid + width;
        let base_clamp = base.max(0);

        let width_i = width;
        for y in 0..height {
            let rbound_raw = height - y - phase + width;
            let rbound = rbound_raw.min(width);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };

            if y < cs {
                for j in 0..width {
                    row_put(out_row, j as usize, row_get(row2, j as i64));
                }
            } else {
                let row1 = px_row(src1, s1w, s1h, (y - cs) as i64);
                let lim = cs.min(width);
                for j in 0..lim {
                    row_put(out_row, j as usize, row_get(row2, j as i64));
                }
                let mut j = lim;
                if j < rbound {
                    while j < rbound {
                        row_put(out_row, j as usize, row_get(row1, (j - cs) as i64));
                        j += 1;
                    }
                }
                while j < width {
                    row_put(out_row, j as usize, row_get(row2, j as i64));
                    j += 1;
                }
            }

            if y > base_clamp && y <= fold_mid {
                let col0 = (width - phase + 12).max(0);
                let shade = (((y - base_clamp) * 63) / 8) & 0xff;
                let end = rbound.min(width);
                let mut j = col0;
                while j < end {
                    if j >= 0 && j < width_i {
                        let cur = row_get(Some(out_row), j as i64);
                        row_put(
                            out_row,
                            j as usize,
                            blend_packed(cur, 0xff00_0000, shade),
                        );
                    }
                    j += 1;
                }
            } else if y > fold_mid && y <= fold_end {
                let mut local_c = (height - cs) - 1;
                let colbase = width - phase + 8;
                let mut istk24 = colbase;
                let backrow = (y - fold_mid).clamp(0, width - 1);
                let backbase = backrow * height - colbase;
                let mut start = colbase;
                if colbase < 0 {
                    istk24 = 0;
                    local_c += colbase;
                    start = 0;
                }
                let mut rb = rbound;
                if (local_c - rb) + start < 0 {
                    rb = local_c + start;
                }

                if rb > start {
                    for j in start..rb {
                        if j >= 0 && j < width_i {
                            let idx = backbase + j;
                            let bb = if idx >= 0 && (idx as usize) < self.back_buf.len() {
                                self.back_buf[idx as usize]
                            } else {
                                0
                            };
                            let cur = row_get(Some(out_row), j as i64);
                            row_put(
                                out_row,
                                j as usize,
                                blend_packed(cur, bb, self.alpha),
                            );
                        }
                    }
                }

                // Highlight rise (rb-24 .. rb-16)
                {
                    let mut j = rb - 0x18;
                    if j < istk24 {
                        j = istk24;
                    }
                    let end = rb - 0x10;
                    let mut ratio = (j - end) * 0x7f;
                    while j < end {
                        let s = (ratio / 8) + 0x7f;
                        if j >= 0 && j < width_i {
                            let cur = row_get(Some(out_row), j as i64);
                            row_put(
                                out_row,
                                j as usize,
                                blend_packed(cur, 0xffff_ffff, s),
                            );
                        }
                        ratio += 0x7f;
                        j += 1;
                    }
                }
                // Highlight fall (rb-16 .. rb-8)
                {
                    let mut j = rb - 0x10;
                    if j < istk24 {
                        j = istk24;
                    }
                    let end = rb - 8;
                    let mut ratio = (end - j) * 0x7f;
                    while j < end {
                        let s = ratio / 8;
                        if j >= 0 && j < width_i {
                            let cur = row_get(Some(out_row), j as i64);
                            row_put(
                                out_row,
                                j as usize,
                                blend_packed(cur, 0xffff_ffff, s),
                            );
                        }
                        ratio -= 0x7f;
                        j += 1;
                    }
                }
                // Fold edge shadow (rb-8 .. rb)
                {
                    let mut j = istk24;
                    if j < rb - 8 {
                        j = rb - 8;
                    }
                    let mut ratio = (j - rb) * 0xff;
                    while j < rb {
                        let s = (ratio / 8) + 0xff;
                        if j >= 0 && j < width_i {
                            let cur = row_get(Some(out_row), j as i64);
                            row_put(
                                out_row,
                                j as usize,
                                blend_packed(cur, 0xff00_0000, s),
                            );
                        }
                        ratio += 0xff;
                        j += 1;
                    }
                }
            }
        }
    }
}

pub struct FlutterProvider;

impl TransitionProvider for FlutterProvider {
    fn name(&self) -> &'static str {
        "flutter"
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
        let back = option_number(vm, req.options, "back").unwrap_or(0) as i32 as u32;
        let mut slip = option_number(vm, req.options, "slip").unwrap_or(8) as i32;
        let alpha = option_number(vm, req.options, "alpha").unwrap_or(0xff) as i32;
        let maxslip = req.height.min(req.width) as i32;
        if slip < 0 {
            slip = 0;
        }
        if slip > maxslip {
            slip = maxslip;
        }
        let width = req.width as i32;
        let height = req.height as i32;
        Ok(TransitionSetup {
            handler: Box::new(FlutterHandler {
                time_ms: time,
                width,
                height,
                slip,
                alpha: alpha & 0xff,
                back_color: back | 0xff00_0000,
                back_alpha: ((back >> 24) & 0xff) as i32,
                back_buf: vec![0u32; width.max(0) as usize * height.max(0) as usize],
                back_built: false,
                call_state: 0,
                second_raw_elapsed: 0,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
