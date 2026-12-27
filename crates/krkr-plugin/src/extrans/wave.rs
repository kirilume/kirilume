//! `wave` transition handler, ported from `plugins/extrans/wave.cpp`.

use std::f64::consts::PI;

use krkr_core::main::plugin::{
    option_number, option_real, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    blend_packed, out_row_mut, px_row, row_get, row_put, wave_blend_px, START_FAILED,
};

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

pub struct WaveHandler {
    time_ms: i64,
    half_time: i64,
    layer_type: i64,
    width: i32,
    height: i32,
    max_h: i32,
    max_omega: f64,
    bg_color1: u32,
    bg_color2: u32,
    wave_type: i32,
}

impl TransitionHandler for WaveHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let w = self.width;
        let h = self.height;
        if w <= 0 || h <= 0 {
            return;
        }
        let time = self.time_ms.max(2);
        let half = self.half_time.max(1);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let mut t = cur_time;
        if t >= half {
            t = time - t;
        }
        if t < 0 {
            t = 0;
        }
        let tt = ((PI / 2.0) * (t as f64) / (half as f64)).sin();
        let cur_h = (tt * self.max_h as f64) as i32;
        let cur_omega = match self.wave_type {
            0 => self.max_omega * tt,
            1 => self.max_omega * ((time - cur_time) as f64) / (time as f64),
            2 => self.max_omega * (cur_time as f64) / (time as f64),
            _ => 0.0,
        };
        let cur_rad_start = -cur_omega * ((h / 2) as f64);
        let blend_ratio = (((cur_time * 255) / time).min(255)) as i32;
        let cur_bg = blend_packed(self.bg_color1, self.bg_color2, blend_ratio);

        let wu = w as usize;
        let hu = h as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        let mut rad = cur_rad_start;
        for y in 0..hu {
            let d = ((rad.sin()) * cur_h as f64) as i32;
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let Some(out_row) = out_row_mut(out, wu, hu, y as i64) else {
                rad += cur_omega;
                continue;
            };

            if d > 0 {
                let (mut l, mut r) = (0, d);
                if clip_i(&mut l, &mut r, 0, w) {
                    for x in l..r {
                        row_put(out_row, x as usize, cur_bg);
                    }
                }
            }
            if d < 0 {
                let (mut l, mut r) = (d + w, w);
                if clip_i(&mut l, &mut r, 0, w) {
                    for x in l..r {
                        row_put(out_row, x as usize, cur_bg);
                    }
                }
            }
            let (mut l, mut r) = (d, w + d);
            if clip_i(&mut l, &mut r, 0, w) {
                for x in l..r {
                    let sx = x - d;
                    let s1 = row_get(row1, sx as i64);
                    let s2 = row_get(row2, sx as i64);
                    let v = wave_blend_px(s1, s2, blend_ratio, self.layer_type);
                    row_put(out_row, x as usize, v);
                }
            }
            rad += cur_omega;
        }
    }
}

pub struct WaveProvider;

impl TransitionProvider for WaveProvider {
    fn name(&self) -> &'static str {
        "wave"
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
        let max_h = option_number(vm, req.options, "maxh").unwrap_or(50) as i32;
        let max_omega = option_real(vm, req.options, "maxomega").unwrap_or(0.2);
        let bg_color1 = option_number(vm, req.options, "bgcolor1").unwrap_or(0) as i32 as u32;
        let bg_color2 = option_number(vm, req.options, "bgcolor2").unwrap_or(0) as i32 as u32;
        let wave_type = option_number(vm, req.options, "wavetype").unwrap_or(0) as i32;
        Ok(TransitionSetup {
            handler: Box::new(WaveHandler {
                time_ms: time,
                half_time: time / 2,
                layer_type: req.layer_type,
                width: req.width as i32,
                height: req.height as i32,
                max_h,
                max_omega,
                bg_color1,
                bg_color2,
                wave_type,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
