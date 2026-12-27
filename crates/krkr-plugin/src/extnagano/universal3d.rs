//! `3duniversal` transition handler, ported from `plugins/extNagano/3duniversal.cpp`.

use krkr_core::main::plugin::{
    option_number, option_real, option_string, TransitionFrame, TransitionHandler,
    TransitionProvider, TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::extnagano::rule::RuleImage;
use crate::transition_util::{
    blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

const DENOM: f64 = 255.0;
const TWO_PI: f64 = 6.283185307179586;
const TRIG_SCALE: f64 = 1024.0;

fn load_rule_pixel_hsb(argb: u32) -> u32 {
    let r = ((argb >> 16) & 0xff) as i32;
    let g = ((argb >> 8) & 0xff) as i32;
    let b = (argb & 0xff) as i32;

    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let chroma = mx - mn;

    let mut hue = 0i32;
    if chroma != 0 {
        let mut h6 = if g == mx {
            (b - r) * 60 / chroma + 120
        } else if b == mx {
            (r - g) * 60 / chroma + 240
        } else if g < b {
            (g - b) * 60 / chroma + 360
        } else {
            (g - b) * 60 / chroma
        };
        if h6 < 0 {
            h6 += 360;
        }
        hue = h6 * 255 / 360;
        if hue > 255 {
            hue = 255;
        }
    }
    let mut sat = if mx == 0 { 0 } else { chroma * 255 / mx };
    sat *= 2;
    if sat > 255 {
        sat = 255;
    }
    let inv_v = 255 - mx;
    (hue as u32) | ((sat as u32) << 8) | ((inv_v as u32) << 16)
}

fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

fn build_move_table(table: &mut [i32; 256], accel: f64, speed: f64, bound: i32) {
    let mut period = 255 - bound;
    if period < 1 {
        period = 1;
    }
    for (t, slot) in table.iter_mut().enumerate() {
        let te = if bound > 0 {
            (t as i32 % period) as f64
        } else {
            t as f64
        };
        let v = accel * te * te / 2.0 + speed * te;
        *slot = (v + 0.5).floor() as i32;
    }
}

pub struct Universal3dHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    out_buf: Vec<u32>,
    rule_buf: Vec<u32>,
    prev_phase: i32,
    dirty: bool,
    src1_static: bool,
    src2_static: bool,
    cos_table: [i32; 256],
    sin_table: [i32; 256],
    move_table1: [i32; 256],
    move_table2: [i32; 256],
    opa_table_a: [i32; 256],
    opa_table_b: [i32; 256],
}

impl Universal3dHandler {
    #[allow(clippy::too_many_arguments)]
    fn new(
        time_ms: i64,
        width: i32,
        height: i32,
        rule: &RuleImage,
        hsb: bool,
        accel1: f64,
        speed1: f64,
        bound1: i32,
        accel2: f64,
        speed2: f64,
        bound2: i32,
    ) -> Self {
        let w = width.max(0) as usize;
        let h = height.max(0) as usize;
        let mut rule_buf = vec![0u32; w * h];
        if rule.width > 0 && rule.height > 0 {
            for y in 0..h {
                let sy = y.min(rule.height as usize - 1);
                let rule_row = &rule.pixels
                    [sy * rule.width as usize..(sy + 1) * rule.width as usize];
                let dst = &mut rule_buf[y * w..(y + 1) * w];
                for x in 0..w {
                    let sx = x.min(rule.width as usize - 1);
                    let px = rule_row[sx];
                    dst[x] = if hsb { load_rule_pixel_hsb(px) } else { px };
                }
            }
        }

        let mut cos_table = [0i32; 256];
        let mut sin_table = [0i32; 256];
        for i in 0..256usize {
            let angle = i as f64 * TWO_PI / DENOM;
            cos_table[i] = (angle.cos() * TRIG_SCALE + 0.5).floor() as i32;
            sin_table[i] = (angle.sin() * TRIG_SCALE + 0.5).floor() as i32;
        }

        let bound1 = clamp_i(bound1, 0, 0x7f);
        let bound2 = clamp_i(bound2, 0, 0x7f);
        let mut move_table1 = [0i32; 256];
        let mut move_table2 = [0i32; 256];
        build_move_table(&mut move_table1, accel1, speed1, bound1);
        build_move_table(&mut move_table2, accel2, speed2, bound2);

        Universal3dHandler {
            time_ms,
            width,
            height,
            out_buf: vec![0u32; w * h],
            rule_buf,
            prev_phase: 0,
            dirty: true,
            src1_static: accel1 == 0.0 && speed1 == 0.0,
            src2_static: accel2 == 0.0 && speed2 == 0.0,
            cos_table,
            sin_table,
            move_table1,
            move_table2,
            opa_table_a: [0; 256],
            opa_table_b: [0; 256],
        }
    }

    fn copy_src_to_out(
        out_buf: &mut [u32],
        width: usize,
        height: usize,
        src: &[u8],
        sw: usize,
        sh: usize,
    ) {
        for y in 0..height {
            let row = px_row(src, sw, sh, y as i64);
            let dst = &mut out_buf[y * width..(y + 1) * width];
            for (x, slot) in dst.iter_mut().enumerate() {
                *slot = row_get(row, x as i64);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scatter_move(
        out_buf: &mut [u32],
        rule_buf: &[u32],
        cos_table: &[i32; 256],
        sin_table: &[i32; 256],
        move_table: &[i32; 256],
        opa_table: &[i32; 256],
        width: usize,
        height: usize,
        src: &[u8],
        sw: usize,
        sh: usize,
        phase_arg: i32,
    ) {
        for y in 0..height {
            let src_row = px_row(src, sw, sh, y as i64);
            let rule_row = &rule_buf[y * width..(y + 1) * width];
            for x in 0..width {
                let rpix = rule_row[x];
                let dir = (rpix & 0xff) as usize;
                let spd = ((rpix >> 8) & 0xff) as i64;
                let start = ((rpix >> 16) & 0xff) as i32;

                if phase_arg - start < 0 {
                    out_buf[y * width + x] = row_get(src_row, x as i64);
                    continue;
                }
                let mv_idx = (phase_arg - start) as usize;
                let mv = if mv_idx < 256 { move_table[mv_idx] } else { 0 };
                let dx = (cos_table[dir] as i64 * spd * mv as i64) >> 19;
                let dy = (sin_table[dir] as i64 * spd * mv as i64) >> 19;
                let nx = x as i64 + dx;
                let ny = y as i64 + dy;
                if nx < 0 || nx >= width as i64 || ny < 0 || ny >= height as i64 {
                    continue;
                }
                let mut opa = opa_table[start as usize];
                if opa < 0 {
                    opa = 0;
                } else if opa > 255 {
                    opa = 255;
                }
                let di = ny as usize * width + nx as usize;
                out_buf[di] = blend_packed(out_buf[di], row_get(src_row, x as i64), opa);
            }
        }
    }
}

impl TransitionHandler for Universal3dHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = width as usize;
        let h = height as usize;
        let time = self.time_ms.max(2);
        let elapsed = f.elapsed_ms.max(0);
        let phase = if elapsed >= time {
            0xff
        } else {
            ((elapsed * 0xff) / time) as i32
        };
        if self.prev_phase != phase {
            self.dirty = true;
            self.prev_phase = phase;
        }

        if self.dirty {
            for j in 0..256usize {
                let ji = j as i32;
                let a = ((phase - ji) * 0xff) / (256 - ji);
                self.opa_table_a[j] = a.max(0);
                let b = (((0xff - phase) - ji) * 0xff) / (256 - ji);
                self.opa_table_b[j] = b.max(0);
            }

            let src1 = f.src1;
            let src2 = f.src2;
            let (s1w, s1h) = (f.src1_w, f.src1_h);
            let (s2w, s2h) = (f.src2_w, f.src2_h);
            if self.src2_static {
                Self::copy_src_to_out(&mut self.out_buf, w, h, src2, s2w, s2h);
                Self::scatter_move(
                    &mut self.out_buf,
                    &self.rule_buf,
                    &self.cos_table,
                    &self.sin_table,
                    &self.move_table1,
                    &self.opa_table_a,
                    w,
                    h,
                    src1,
                    s1w,
                    s1h,
                    phase,
                );
            } else if self.src1_static {
                Self::copy_src_to_out(&mut self.out_buf, w, h, src1, s1w, s1h);
                Self::scatter_move(
                    &mut self.out_buf,
                    &self.rule_buf,
                    &self.cos_table,
                    &self.sin_table,
                    &self.move_table2,
                    &self.opa_table_b,
                    w,
                    h,
                    src2,
                    s2w,
                    s2h,
                    0xff - phase,
                );
            } else {
                self.out_buf.fill(0);
                Self::scatter_move(
                    &mut self.out_buf,
                    &self.rule_buf,
                    &self.cos_table,
                    &self.sin_table,
                    &self.move_table1,
                    &self.opa_table_a,
                    w,
                    h,
                    src1,
                    s1w,
                    s1h,
                    phase,
                );
                Self::scatter_move(
                    &mut self.out_buf,
                    &self.rule_buf,
                    &self.cos_table,
                    &self.sin_table,
                    &self.move_table2,
                    &self.opa_table_b,
                    w,
                    h,
                    src2,
                    s2w,
                    s2h,
                    0xff - phase,
                );
            }
            self.dirty = false;
        }

        let out = &mut f.out;
        for y in 0..h {
            if let Some(out_row) = out_row_mut(out, w, h, y as i64) {
                let src = &self.out_buf[y * w..(y + 1) * w];
                for x in 0..w {
                    row_put(out_row, x, src[x]);
                }
            }
        }
    }
}

pub struct Universal3dProvider;

fn get_opt_double(vm: &mut Vm, options: &tjs2::Value, primary: &str, alias: &str, def: f64) -> f64 {
    let mut v = def;
    if let Some(x) = option_real(vm, options, primary) {
        v = x;
    }
    if let Some(x) = option_real(vm, options, alias) {
        v = x;
    }
    v
}

impl TransitionProvider for Universal3dProvider {
    fn name(&self) -> &'static str {
        "3duniversal"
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
        let hsb = option_string(vm, req.options, "type")
            .map(|s| s == "HSB")
            .unwrap_or(false);
        let accel1 = get_opt_double(vm, req.options, "accel1", "a1", 0.0);
        let speed1 = get_opt_double(vm, req.options, "speed1", "s1", 0.0);
        let accel2 = get_opt_double(vm, req.options, "accel2", "a2", 0.0);
        let speed2 = get_opt_double(vm, req.options, "speed2", "s2", 0.0);
        let bound1 = option_number(vm, req.options, "bound1").unwrap_or(0) as i32;
        let bound2 = option_number(vm, req.options, "bound2").unwrap_or(0) as i32;
        let rule = RuleImage::from_options(vm, req)?;

        Ok(TransitionSetup {
            handler: Box::new(Universal3dHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                &rule,
                hsb,
                accel1,
                speed1,
                bound1,
                accel2,
                speed2,
                bound2,
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
