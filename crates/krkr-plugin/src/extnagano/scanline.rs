//! `scanline` transition handler, ported from `plugins/extNagano/scanline.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{out_row_mut, px_row, row_get, row_put, START_FAILED};

pub struct ScanLineHandler {
    time_ms: i64,
    width: i32,
    height: i32,
}

impl TransitionHandler for ScanLineHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let time = self.time_ms.max(2);
        let elapsed = f.elapsed_ms.max(0);
        let pos = if elapsed >= time {
            width
        } else {
            ((width as i64 * elapsed) / time) as i32
        };
        let w = width;
        let wu = width as usize;
        let hu = height as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;
        for y in 0..height {
            let Some(out_row) = out_row_mut(out, wu, hu, y as i64) else {
                continue;
            };
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            if (y & 1) == 0 {
                for c in 0..w {
                    let v = if c < pos {
                        row_get(row2, (c + (w - pos)) as i64)
                    } else {
                        row_get(row1, (c - pos) as i64)
                    };
                    row_put(out_row, c as usize, v);
                }
            } else {
                for c in 0..w {
                    let v = if c < w - pos {
                        row_get(row1, (c + pos) as i64)
                    } else {
                        row_get(row2, (c - (w - pos)) as i64)
                    };
                    row_put(out_row, c as usize, v);
                }
            }
        }
    }
}

pub struct ScanLineProvider;

impl TransitionProvider for ScanLineProvider {
    fn name(&self) -> &'static str {
        "scanline"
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
        Ok(TransitionSetup {
            handler: Box::new(ScanLineHandler {
                time_ms: time,
                width: req.width as i32,
                height: req.height as i32,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
