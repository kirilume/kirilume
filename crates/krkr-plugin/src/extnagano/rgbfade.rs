//! `rgbfade` transition handler, ported from `plugins/extNagano/rgbfade.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    copy_src_row, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct RgbFadeHandler {
    time_ms: i64,
    delay_r_time: i64,
    delay_g_time: i64,
    delay_b_time: i64,
    delay_a_time: i64,
    eff_duration: i64,
}

#[inline]
fn component_opa(elapsed: i64, delay: i64, eff: i64) -> i32 {
    let v = ((elapsed - delay) * 255) / eff.max(1);
    v.clamp(0, 255) as i32
}

impl TransitionHandler for RgbFadeHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let time = self.time_ms.max(2);
        let elapsed = f.elapsed_ms.max(0).min(time);
        let w = f.width;
        let h = f.height;
        if w == 0 || h == 0 {
            return;
        }
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        if elapsed == 0 || elapsed == time {
            let (src, sw, sh) = if elapsed == 0 {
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

        let opa_r = component_opa(elapsed, self.delay_r_time, self.eff_duration);
        let opa_g = component_opa(elapsed, self.delay_g_time, self.eff_duration);
        let opa_b = component_opa(elapsed, self.delay_b_time, self.eff_duration);
        let opa_a = component_opa(elapsed, self.delay_a_time, self.eff_duration);

        for y in 0..h {
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            for x in 0..w {
                let s1 = row_get(row1, x as i64);
                let s2 = row_get(row2, x as i64);
                let s1b = (s1 & 0xff) as i32;
                let s1g = ((s1 >> 8) & 0xff) as i32;
                let s1r = ((s1 >> 16) & 0xff) as i32;
                let s1a = ((s1 >> 24) & 0xff) as i32;
                let s2b = (s2 & 0xff) as i32;
                let s2g = ((s2 >> 8) & 0xff) as i32;
                let s2r = ((s2 >> 16) & 0xff) as i32;
                let s2a = ((s2 >> 24) & 0xff) as i32;
                let db;
                let dg;
                let dr;
                let da;
                if s2a == 0 {
                    db = (s1b * opa_b) & 0xff;
                    dg = (s1g * opa_g) & 0xff;
                    dr = (s1r * opa_r) & 0xff;
                    da = s1a - ((s1a * opa_a) >> 8);
                } else if s1a == 0 {
                    db = (s1b * opa_b) & 0xff;
                    dg = (s1g * opa_g) & 0xff;
                    dr = (s1r * opa_r) & 0xff;
                    da = (s2a * opa_a) >> 8;
                } else {
                    db = s1b + (((s2b - s1b) * opa_b) >> 8);
                    dg = s1g + (((s2g - s1g) * opa_g) >> 8);
                    dr = s1r + (((s2r - s1r) * opa_r) >> 8);
                    da = s1a + (((s2a - s1a) * opa_a) >> 8);
                }
                let v = ((da as u32 & 0xff) << 24)
                    | ((dr as u32 & 0xff) << 16)
                    | ((dg as u32 & 0xff) << 8)
                    | (db as u32 & 0xff);
                row_put(out_row, x, v);
            }
        }
    }
}

pub struct RgbFadeProvider;

impl TransitionProvider for RgbFadeProvider {
    fn name(&self) -> &'static str {
        "rgbfade"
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
        let delay_r = option_number(vm, req.options, "delayR")
            .map(|v| (v as i32).clamp(0, 255))
            .unwrap_or(0);
        let delay_g = option_number(vm, req.options, "delayG")
            .map(|v| (v as i32).clamp(0, 255))
            .unwrap_or(0);
        let delay_b = option_number(vm, req.options, "delayB")
            .map(|v| (v as i32).clamp(0, 255))
            .unwrap_or(0);
        let delay_a = option_number(vm, req.options, "delayA")
            .map(|v| (v as i32).clamp(0, 255))
            .unwrap_or(0);
        let max_delay = delay_r.max(delay_g).max(delay_b).max(delay_a);
        let eff_duration = (((255 - max_delay) as i64 * time) / 255).max(1);
        Ok(TransitionSetup {
            handler: Box::new(RgbFadeHandler {
                time_ms: time,
                delay_r_time: delay_r as i64 * time / 255,
                delay_g_time: delay_g as i64 * time / 255,
                delay_b_time: delay_b as i64 * time / 255,
                delay_a_time: delay_a as i64 * time / 255,
                eff_duration,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
