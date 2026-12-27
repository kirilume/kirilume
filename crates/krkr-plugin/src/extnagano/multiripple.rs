//! `multiripple` transition handler, ported from `plugins/extNagano/multiripple.cpp`.

use std::f64::consts::PI;

use krkr_core::main::plugin::{
    option_number, option_real, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    blend_packed, crt_rand, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

#[derive(Clone, Copy, Default)]
struct MultiRipple {
    center_x: i32,
    center_y: i32,
    phase: i32,
    speed: i32,
    start_time: i32,
    duration: i32,
    end_time: i32,
    drift: i32,
    state: i32,
}

pub struct MultiRippleHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    count: i32,
    blend_unit: i32,
    ripple_travel: i32,
    max_drift: i32,
    dist_map: Vec<u16>,
    drift_a: Vec<i32>,
    drift_b: Vec<i32>,
    drift_len: usize,
    ripples: Vec<MultiRipple>,
}

impl MultiRippleHandler {
    fn get_dist(&self, dx: i32, dy: i32) -> i32 {
        if dx < 0 || dy < 0 || dx >= self.width || dy >= self.height {
            return 0;
        }
        self.dist_map[dy as usize * self.width as usize + dx as usize] as i32
    }

    fn max_corner_dist(&self, mut cx: i32, mut cy: i32) -> i32 {
        let mut rx = self.width - cx - 1;
        if rx < 0 {
            rx = 0;
        }
        let mut ry = self.height - cy - 1;
        if ry < 0 {
            ry = 0;
        }
        if cx < 0 {
            cx = 0;
        } else if cx >= self.width {
            cx = self.width - 1;
        }
        if cy < 0 {
            cy = 0;
        } else if cy >= self.height {
            cy = self.height - 1;
        }
        let mut m = self.get_dist(cx, cy);
        let t = self.get_dist(rx, cy);
        if t > m {
            m = t;
        }
        let t = self.get_dist(cx, ry);
        if t > m {
            m = t;
        }
        let t = self.get_dist(rx, ry);
        if t > m {
            m = t;
        }
        m
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        time_ms: i64,
        width: i32,
        height: i32,
        mut count: i32,
        mut rwidth: i32,
        mut wavecount: i32,
        mut maxdrift: i32,
        roundness: f32,
        delaylast: f64,
    ) -> Self {
        if count < 1 {
            count = 1;
        } else if count > 20 {
            count = 20;
        }
        if rwidth < 1 {
            rwidth = 1;
        }
        if wavecount < 1 {
            wavecount = 1;
        }
        if maxdrift < 0 {
            maxdrift = 0;
        }
        let ripple_travel = rwidth.wrapping_mul(wavecount);
        let blend_unit = (0x2fd_i64 / count as i64) as i32;
        let max_dist = ((width as f64 * width as f64 + height as f64 * height as f64).sqrt()
            + 0.5) as i32;
        let w = width.max(0) as usize;
        let h = height.max(0) as usize;
        let mut dist_map = vec![0u16; w * h];
        for y in 0..height {
            let yy = y as f64 * roundness as f64;
            for x in 0..width {
                let d = ((x as f64 * x as f64) + yy * yy).sqrt();
                let v = ((d + 0.5) as i32).min(65535);
                dist_map[y as usize * w + x as usize] = v as u16;
            }
        }

        let drift_len = (max_dist * 2).max(ripple_travel).max(1) as usize;
        let mut drift_a = vec![0i32; drift_len];
        let mut drift_b = vec![0i32; drift_len];
        let rcp_rw = if rwidth > 0 {
            1.0 / rwidth as f64
        } else {
            0.0
        };
        for i in 0..drift_len {
            if (i as i64) < ripple_travel as i64 {
                let rad = i as f64 * rcp_rw * (PI * 2.0);
                let env = 1.0 - i as f64 / ripple_travel as f64;
                let s = rad.sin() * env;
                let v = maxdrift as f64 * s;
                drift_a[i] = if v < 0.0 {
                    (v - 0.5) as i32
                } else {
                    (v + 0.5) as i32
                };
                drift_b[i] = ((i as i64 * blend_unit as i64) / ripple_travel as i64) as i32;
            } else {
                drift_a[i] = 0;
                drift_b[i] = blend_unit;
            }
        }

        let mut handler = MultiRippleHandler {
            time_ms,
            width,
            height,
            count,
            blend_unit,
            ripple_travel,
            max_drift: maxdrift,
            dist_map,
            drift_a,
            drift_b,
            drift_len,
            ripples: vec![MultiRipple::default(); count as usize],
        };
        handler.build_ripples(delaylast);
        handler
    }

    fn build_ripples(&mut self, delaylast: f64) {
        let cx = self.width >> 1;
        let cy = self.height >> 1;
        if self.count < 2 {
            let mut speed = (((self.max_dist_sum()) as i64 * 0x400) / self.time_ms.max(1)) as i32;
            if speed < 1 {
                speed = 1;
            }
            let dirval = self.max_corner_dist(cx, cy);
            let duration = ((dirval as i64 + self.ripple_travel as i64) * 0x400 / speed as i64) as i32;
            let r = &mut self.ripples[0];
            r.center_x = cx;
            r.center_y = cy;
            r.phase = 0;
            r.speed = speed;
            r.start_time = 0;
            r.duration = duration;
            r.end_time = duration;
            r.drift = 0;
            r.state = 0;
            return;
        }

        let half_time = (self.time_ms >> 1).max(1);
        let mut speed = (((self.max_dist_sum()) as i64 * 0x400) / half_time) as i32;
        if speed < 1 {
            speed = 1;
        }
        let last = self.count - 1;
        {
            let dirval = self.max_corner_dist(cx, cy);
            let r = &mut self.ripples[last as usize];
            r.center_x = cx;
            r.center_y = cy;
            r.phase = 0;
            r.speed = speed;
            r.duration =
                ((dirval as i64 + self.ripple_travel as i64) * 0x400 / speed as i64) as i32;
            r.drift = 0;
            r.state = 0;
        }

        let mindist = (self.width + self.height) / 20;
        for j in (0..last).rev() {
            let rx;
            let ry;
            loop {
                let nx = if self.width > 0 { self.width } else { 1 };
                let ny = if self.height > 0 { self.height } else { 1 };
                let tx = crt_rand() % nx;
                let ty = crt_rand() % ny;
                let neighbor = self.ripples[(j + 1) as usize];
                let ddx = (tx - neighbor.center_x).abs();
                let ddy = (ty - neighbor.center_y).abs();
                if ddx + ddy >= mindist {
                    rx = tx;
                    ry = ty;
                    break;
                }
            }
            let dirval = self.max_corner_dist(rx, ry);
            let r = &mut self.ripples[j as usize];
            r.center_x = rx;
            r.center_y = ry;
            r.phase = 0;
            r.speed = speed;
            r.duration =
                ((dirval as i64 + self.ripple_travel as i64) * 0x400 / speed as i64) as i32;
            r.drift = 0;
            r.state = 0;
        }

        let mut dtmin = self.time_ms;
        for j in 1..last {
            let v = (self.time_ms - self.ripples[j as usize].duration as i64) / j as i64;
            if v < dtmin {
                dtmin = v;
            }
        }
        if dtmin < 0 {
            dtmin = 0;
        }

        let mut acc = 0i64;
        for j in 0..last {
            let r = &mut self.ripples[j as usize];
            r.start_time = acc as i32;
            r.end_time = (acc + r.duration as i64) as i32;
            acc += dtmin;
        }

        let startd = (last as f64 + (delaylast - 1.0)) * dtmin as f64;
        let mut st = if startd < 0.0 {
            (startd - 0.5) as i32
        } else {
            (startd + 0.5) as i32
        };
        if st < 0 {
            st = 0;
        }
        let r = &mut self.ripples[last as usize];
        r.start_time = st;
        r.end_time = st + r.duration;
    }

    fn max_dist_sum(&self) -> i32 {
        let max_dist = ((self.width as f64 * self.width as f64
            + self.height as f64 * self.height as f64)
            .sqrt()
            + 0.5) as i32;
        max_dist + self.ripple_travel
    }
}

impl TransitionHandler for MultiRippleHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let mut finished_count = 0i32;
        for r in self.ripples.iter_mut() {
            if cur_time >= r.end_time as i64 {
                r.state = 2;
                finished_count += 1;
            } else if cur_time >= r.start_time as i64 {
                r.state = 1;
                let dt = cur_time - r.start_time as i64;
                r.phase = ((dt * r.speed as i64) >> 10) as i32;
                let dur = r.duration.max(1);
                let prog = ((dt * 0x100) / dur as i64) as i32;
                r.drift = (!prog) & 0xff;
            } else {
                r.state = 0;
            }
        }
        let base = finished_count * self.blend_unit;
        let max_drift = self.max_drift;

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;
        let rows1: Vec<Option<&[u8]>> = (0..height)
            .map(|y| px_row(src1, s1w, s1h, y as i64))
            .collect();
        let rows2: Vec<Option<&[u8]>> = (0..height)
            .map(|y| px_row(src2, s2w, s2h, y as i64))
            .collect();

        let _ = max_drift;
        for y in 0..height {
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            for x in 0..width {
                let mut blend = base;
                let mut vdisp = 0i32;
                for r in self.ripples.iter() {
                    if r.state != 1 {
                        continue;
                    }
                    let dx = (x - r.center_x).abs();
                    let dy = (y - r.center_y).abs();
                    let dist = self.get_dist(dx, dy);
                    let wc = r.phase - dist;
                    if wc >= 0 {
                        let mut wc = wc;
                        if wc >= self.drift_len as i32 {
                            wc = self.drift_len as i32 - 1;
                        }
                        let wi = wc as usize;
                        blend += self.drift_b[wi];
                        vdisp -= (self.drift_a[wi] * r.drift) >> 8;
                    }
                }
                let row = (y + vdisp).clamp(0, height - 1) as usize;
                let s1 = row_get(rows1[row], x as i64);
                let s2 = row_get(rows2[row], x as i64);
                let ratio = blend & 0xff;
                let (a, b) = if (blend & 0x100) == 0 {
                    (s1, s2)
                } else {
                    (s2, s1)
                };
                let v = (blend_packed(a, b, ratio) & 0x00ff_ffff) | 0xff00_0000;
                row_put(out_row, x as usize, v);
            }
        }
    }
}

pub struct MultiRippleProvider;

impl TransitionProvider for MultiRippleProvider {
    fn name(&self) -> &'static str {
        "multiripple"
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
        let count = option_number(vm, req.options, "count").unwrap_or(1) as i32;
        let wavecount = option_number(vm, req.options, "wavecount").unwrap_or(2) as i32;
        let rwidth = option_number(vm, req.options, "rwidth").unwrap_or(32) as i32;
        let maxdrift = option_number(vm, req.options, "maxdrift").unwrap_or(24) as i32;
        let mut roundness = option_real(vm, req.options, "roundness").unwrap_or(1.0) as f32;
        let delaylast = option_real(vm, req.options, "delaylast").unwrap_or(1.0);
        if roundness <= 0.0 {
            roundness = 1.0;
        }
        Ok(TransitionSetup {
            handler: Box::new(MultiRippleHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                count,
                rwidth,
                wavecount,
                maxdrift,
                roundness,
                delaylast,
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
