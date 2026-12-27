//! `spin` transition handler, ported from `plugins/extNagano/spin.cpp`.

use std::f64::consts::PI;

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    copy_src_row, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct SpinHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    dist: f64,
    type1: i32,
    type2: i32,
    col1: Vec<i32>,
    col2: Vec<i32>,
    slope1: Vec<i32>,
    slope2: Vec<i32>,
    select: Vec<i32>,
}

fn compute_columns(
    width: i32,
    dist: f64,
    ty: i32,
    theta: f64,
    col: &mut [i32],
    slope: &mut [i32],
) {
    let w = width.max(0) as usize;
    if w == 0 {
        return;
    }
    if ty == -1 {
        for x in 0..w {
            col[x] = x as i32;
            slope[x] = 256;
        }
        return;
    }
    let (axis_src, axis_screen) = if ty == 4 || ty == 5 {
        (0.0, 0.0)
    } else if ty == 6 || ty == 7 {
        (width as f64, width as f64)
    } else {
        (width as f64 * 0.5, width as f64 * 0.5)
    };
    let c = theta.cos();
    let s = theta.sin();
    for x in 0..w {
        let u = x as f64 - axis_screen;
        let denom = dist * c - u * s;
        let valid = denom.abs() > 1e-6;
        let mut sxi = width;
        let mut slp = 256i32;
        if valid {
            let x0 = u * dist / denom;
            let sx = axis_src + x0;
            let zpd = x0 * s + dist;
            if zpd > 1e-6 && sx >= 0.0 && sx < width as f64 {
                let mut sx_i = (sx + 0.5).floor() as i32;
                if sx_i < 0 {
                    sx_i = 0;
                } else if sx_i >= width {
                    sx_i = width - 1;
                }
                let sl = (256.0 * zpd / dist + 0.5).floor();
                let sl_i = if sl >= i32::MAX as f64 {
                    i32::MAX
                } else if sl <= i32::MIN as f64 {
                    i32::MIN
                } else {
                    sl as i32
                };
                sxi = sx_i;
                slp = sl_i.max(1);
            }
        }
        col[x] = sxi;
        slope[x] = slp;
    }
}

impl TransitionHandler for SpinHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let mut elapsed = f.elapsed_ms.max(0);
        if elapsed >= time {
            elapsed = time;
        }
        if elapsed == 0 {
            elapsed = 1;
        }
        let cur_pos = elapsed;

        if cur_pos == time {
            let out = &mut f.out;
            for y in 0..h {
                if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                    copy_src_row(px_row(f.src2, f.src2_w, f.src2_h, y as i64), out_row, w);
                }
            }
            return;
        }
        if cur_pos == 0 {
            let out = &mut f.out;
            for y in 0..h {
                if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                    copy_src_row(px_row(f.src1, f.src1_w, f.src1_h, y as i64), out_row, w);
                }
            }
            return;
        }

        let r = cur_pos as f64 / time as f64;
        let sign1 = if (self.type1 & 1) == 0 { 1.0 } else { -1.0 };
        let sign2 = -if (self.type2 & 1) == 0 { 1.0 } else { -1.0 };
        let theta1 = if self.type1 == -1 {
            0.0
        } else {
            sign1 * (PI * 0.5) * r
        };
        let theta2 = if self.type2 == -1 {
            0.0
        } else {
            sign2 * (PI * 0.5) * (r - 1.0)
        };

        compute_columns(
            width,
            self.dist,
            self.type1,
            theta1,
            &mut self.col1,
            &mut self.slope1,
        );
        compute_columns(
            width,
            self.dist,
            self.type2,
            theta2,
            &mut self.col2,
            &mut self.slope2,
        );
        for x in 0..w {
            let v1 = self.col1[x];
            let ok1 = v1 >= 0 && v1 < width;
            let v2 = self.col2[x];
            let ok2 = v2 >= 0 && v2 < width;
            self.select[x] = if !ok1 {
                if ok2 {
                    1
                } else {
                    -1
                }
            } else if ok2 && self.slope2[x] < self.slope1[x] {
                1
            } else {
                0
            };
        }

        let hc = height >> 1;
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

        for y in 0..height {
            let yc = y - hc;
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            for c in 0..width {
                let sel = self.select[c as usize];
                let v = if sel == 0 {
                    let srow =
                        ((self.slope1[c as usize] as i64 * yc as i64) >> 8) + hc as i64;
                    if srow >= 0 && srow < height as i64 {
                        row_get(rows1[srow as usize], self.col1[c as usize] as i64)
                    } else {
                        0
                    }
                } else if sel == 1 {
                    let srow =
                        ((self.slope2[c as usize] as i64 * yc as i64) >> 8) + hc as i64;
                    if srow >= 0 && srow < height as i64 {
                        row_get(rows2[srow as usize], self.col2[c as usize] as i64)
                    } else {
                        0
                    }
                } else {
                    0
                };
                row_put(out_row, c as usize, v);
            }
        }
    }
}

pub struct SpinProvider;

impl TransitionProvider for SpinProvider {
    fn name(&self) -> &'static str {
        "spin"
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
        let type1 = option_number(vm, req.options, "type1").unwrap_or(0) as i32;
        let type2 = option_number(vm, req.options, "type2").unwrap_or(1) as i32;
        let width = req.width as i32;
        let w = width.max(0) as usize;
        Ok(TransitionSetup {
            handler: Box::new(SpinHandler {
                time_ms: time,
                width,
                height: req.height as i32,
                dist: width as f64 * 2.0,
                type1,
                type2,
                col1: vec![0; w],
                col2: vec![0; w],
                slope1: vec![0; w],
                slope2: vec![0; w],
                select: vec![0; w],
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
