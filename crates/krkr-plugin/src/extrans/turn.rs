//! `turn` transition handler, ported from `plugins/extrans/turn.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::extrans::turntrans_table::TURN_TRANS_PARAMS;
use crate::transition_util::{blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED};

const TURN_WIDTH_FACTOR: i32 = 2;

const GLOSS: [i32; 64] = [
    0, 0, 0, 0, 16, 48, 80, 128, 192, 128, 80, 48, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0,
];

pub struct TurnHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    bg_color: u32,
}

#[inline]
fn clip_i(l: &mut i32, r: &mut i32, cl: i32, cr: i32) -> bool {
    if *l < cl {
        *l = cl;
    }
    if *r > cr {
        *r = cr;
    }
    *l < *r
}

impl TransitionHandler for TurnHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let time = self.time_ms.max(2);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let xcount = (width - 1) / 64 + 1;
        let ycount = (height - 1) / 64 + 1;
        let phase = ((cur_time * (64 + (xcount + ycount) * TURN_WIDTH_FACTOR) as i64) / time
            - (ycount * TURN_WIDTH_FACTOR) as i64) as i32;

        let wu = width as usize;
        let hu = height as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        let startx = 0i32;
        let starty = 0i32;
        let endx = (width - 1) / 64;
        let endy = (height - 1) / 64;

        for by in starty..=endy {
            let bt = by * 64;
            for bx in startx..=endx {
                let bl = bx * 64;
                let mut phase_local = phase - (bx - by) * TURN_WIDTH_FACTOR;
                if phase_local < 0 {
                    phase_local = 0;
                }
                if phase_local > 63 {
                    phase_local = 63;
                }
                let gl = GLOSS[phase_local as usize];

                let mut l = bl;
                let mut r = bl + 64;
                let mut t = bt;
                let mut b = bt + 64;
                if !clip_i(&mut l, &mut r, 0, width) || !clip_i(&mut t, &mut b, 0, height) {
                    continue;
                }

                if phase_local == 0 || phase_local == 63 {
                    let (src, sw, sh) = if phase_local == 0 {
                        (src1, s1w, s1h)
                    } else {
                        (src2, s2w, s2h)
                    };
                    for yy in t..b {
                        let src_row = px_row(src, sw, sh, yy as i64);
                        if let Some(out_row) = out_row_mut(out, wu, hu, yy as i64) {
                            let x0 = l as usize * 4;
                            let x1 = (r as usize * 4).min(out_row.len());
                            if x0 < x1 {
                                if let Some(src_row) = src_row {
                                    let x1 = x1.min(src_row.len());
                                    if x0 < x1 {
                                        out_row[x0..x1].copy_from_slice(&src_row[x0..x1]);
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }

                let (src, sw, sh) = if phase_local < 32 {
                    (src1, s1w, s1h)
                } else {
                    (src2, s2w, s2h)
                };
                let line = (t - by * 64) as usize;
                let start = l - bx * 64;
                let end = r - bx * 64;

                for yy in t..b {
                    let row_idx = phase_local as usize * 64 + line + (yy - t) as usize;
                    let params = &TURN_TRANS_PARAMS[row_idx.min(TURN_TRANS_PARAMS.len() - 1)];
                    let src_row = px_row(src, sw, sh, yy as i64);
                    let Some(out_row) = out_row_mut(out, wu, hu, yy as i64) else {
                        continue;
                    };
                    let base_x = bx * 64;

                    // Left background
                    let (mut fl, mut fr) = (0i32, params.start);
                    if clip_i(&mut fl, &mut fr, start, end) {
                        for x in fl..fr {
                            row_put(out_row, (base_x + x) as usize, self.bg_color);
                        }
                    }
                    // Right background
                    let (mut fl, mut fr) = (params.start + params.len, 64);
                    if clip_i(&mut fl, &mut fr, start, end) {
                        for x in fl..fr {
                            row_put(out_row, (base_x + x) as usize, self.bg_color);
                        }
                    }
                    // Transformed source
                    let (mut fl, mut fr) = (params.start, params.start + params.len);
                    if clip_i(&mut fl, &mut fr, start, end) {
                        let mut sx = params.sx as i64
                            + params.stepx as i64 * (fl - params.start) as i64;
                        let mut sy = params.sy as i64
                            + params.stepy as i64 * (fl - params.start) as i64;
                        for x in fl..fr {
                            let src_y = by as i64 * 64 + (sy >> 16);
                            let src_x = base_x as i64 + (sx >> 16);
                            let v = if src_y >= height as i64 {
                                self.bg_color
                            } else {
                                let px = row_get(src_row, src_x);
                                if gl != 0 {
                                    blend_packed(px, 0x00ff_ffff, gl)
                                } else {
                                    px
                                }
                            };
                            row_put(out_row, (base_x + x) as usize, v);
                            sx += params.stepx as i64;
                            sy += params.stepy as i64;
                        }
                    }
                }
            }
        }
    }
}

pub struct TurnProvider;

impl TransitionProvider for TurnProvider {
    fn name(&self) -> &'static str {
        "turn"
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
        let bg_color = option_number(vm, req.options, "bgcolor").unwrap_or(0) as i32 as u32;
        Ok(TransitionSetup {
            handler: Box::new(TurnHandler {
                time_ms: time,
                width: req.width as i32,
                height: req.height as i32,
                bg_color,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
