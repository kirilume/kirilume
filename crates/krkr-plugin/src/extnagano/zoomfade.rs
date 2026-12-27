//! `zoomfade` transition handler, ported from `plugins/extNagano/zoomfade.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED};

fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

pub struct ZoomFadeHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    zoom1: f64,
    zoom2: f64,
    xmap1: Vec<i32>,
    xmap2: Vec<i32>,
}

impl TransitionHandler for ZoomFadeHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let elapsed = f.elapsed_ms.max(0).min(time);
        let phase = (((elapsed * 255) / time) as i32).min(255);
        let src_scale = 1.0 / (((self.zoom1 - 1.0) * phase as f64) / 255.0 + 1.0);
        let dest_scale = 1.0 / (self.zoom2 - ((self.zoom2 - 1.0) * phase as f64) / 255.0);

        let cx = width as f64 * 0.5;
        let cy = height as f64 * 0.5;
        if self.xmap1.len() < w {
            self.xmap1.resize(w, 0);
            self.xmap2.resize(w, 0);
        }
        for c in 0..w {
            let cf = c as f64;
            let xs = (cx + (cf - cx) * src_scale) as i32;
            let xd = (cx + (cf - cx) * dest_scale) as i32;
            self.xmap1[c] = clamp_i(xs, 0, width - 1);
            self.xmap2[c] = clamp_i(xd, 0, width - 1);
        }

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;
        for out_y in 0..height {
            let oy = out_y as f64;
            let ys1 = clamp_i((cy + (oy - cy) * src_scale) as i32, 0, height - 1);
            let ys2 = clamp_i((cy + (oy - cy) * dest_scale) as i32, 0, height - 1);
            let row1 = px_row(src1, s1w, s1h, ys1 as i64);
            let row2 = px_row(src2, s2w, s2h, ys2 as i64);
            let Some(out_row) = out_row_mut(out, w, h, out_y as i64) else {
                continue;
            };
            for c in 0..w {
                let s1 = row_get(row1, self.xmap1[c] as i64);
                let s2 = row_get(row2, self.xmap2[c] as i64);
                let s1a = s1 >> 24;
                let s2a = s2 >> 24;
                let col = if s2a == 0 {
                    let na = (s1a * (255 - phase) as u32) >> 8;
                    (s1 & 0x00ff_ffff) | (na << 24)
                } else if s1a == 0 {
                    let na = (s2a * phase as u32) >> 8;
                    (s2 & 0x00ff_ffff) | (na << 24)
                } else {
                    blend_packed(s1, s2, phase)
                };
                row_put(out_row, c, col);
            }
        }
    }
}

pub struct ZoomFadeProvider;

impl TransitionProvider for ZoomFadeProvider {
    fn name(&self) -> &'static str {
        "zoomfade"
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
        let zoom1 = option_number(vm, req.options, "zoom1").unwrap_or(100) as i32;
        let zoom2 = option_number(vm, req.options, "zoom2").unwrap_or(200) as i32;
        let width = req.width as i32;
        Ok(TransitionSetup {
            handler: Box::new(ZoomFadeHandler {
                time_ms: time,
                width,
                height: req.height as i32,
                zoom1: zoom1 as f64 / 100.0,
                zoom2: zoom2 as f64 / 100.0,
                xmap1: vec![0; width.max(0) as usize],
                xmap2: vec![0; width.max(0) as usize],
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
