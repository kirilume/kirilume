//! `mosaic` transition handler, ported from `plugins/extrans/mosaic.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct MosaicHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    max_block_size: i32,
}

impl TransitionHandler for MosaicHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let time = self.time_ms.max(2);
        let half = (time / 2).max(1);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let mut t = cur_time;
        if t >= half {
            t = time - t;
        }
        if t < 0 {
            t = 0;
        }
        let bs = (((self.max_block_size as i64 - 2) * t) / half + 2) as i32;
        if bs <= 0 {
            return;
        }
        let blend_ratio = (((cur_time * 255) / time).min(255)) as i32;

        let w64 = width as i64;
        let h64 = height as i64;
        let bs64 = bs as i64;
        let x = (w64 / 2) / bs64 * bs64;
        let y = (h64 / 2) / bs64 * bs64;
        let mut ofs_x = (w64 - bs64) / 2 - x;
        let mut ofs_y = (h64 - bs64) / 2 - y;
        if ofs_x > 0 {
            ofs_x -= bs64;
        }
        if ofs_y > 0 {
            ofs_y -= bs64;
        }

        let startx = (0 - ofs_x) / bs64;
        let endx = (w64 - 1 - ofs_x) / bs64;
        let starty = (0 - ofs_y) / bs64;
        let endy = (h64 - 1 - ofs_y) / bs64;
        let bs2 = bs >> 1;

        let wu = width as usize;
        let hu = height as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        for by in starty..=endy {
            let bt = by * bs64 + ofs_y;
            let btm = bt + bs64;
            let ct = bt.max(0);
            let cb = btm.min(h64);
            if ct >= cb {
                continue;
            }
            for bx in startx..=endx {
                let bl = bx * bs64 + ofs_x;
                let br = bl + bs64;
                let cl = bl.max(0);
                let cr = br.min(w64);
                if cl >= cr {
                    continue;
                }
                let mx = (bl + bs2 as i64).clamp(0, w64 - 1);
                let my = (bt + bs2 as i64).clamp(0, h64 - 1);
                let row1 = px_row(src1, s1w, s1h, my);
                let row2 = px_row(src2, s2w, s2h, my);
                let pa = row_get(row1, mx);
                let pb = row_get(row2, mx);
                let px = blend_packed(pa, pb, blend_ratio);
                for yy in ct..cb {
                    if let Some(out_row) = out_row_mut(out, wu, hu, yy) {
                        for xx in cl..cr {
                            row_put(out_row, xx as usize, px);
                        }
                    }
                }
            }
        }
    }
}

pub struct MosaicProvider;

impl TransitionProvider for MosaicProvider {
    fn name(&self) -> &'static str {
        "mosaic"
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
        let max_block_size = option_number(vm, req.options, "maxsize").unwrap_or(30) as i32;
        Ok(TransitionSetup {
            handler: Box::new(MosaicHandler {
                time_ms: time,
                width: req.width as i32,
                height: req.height as i32,
                max_block_size,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
