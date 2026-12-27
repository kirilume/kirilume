//! `morphing` transition handler, ported from `plugins/extNagano/morphing.cpp`.

use krkr_core::main::plugin::{
    option_number, option_value, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Value, Vm};

use crate::transition_util::{
    blend_packed, copy_src_row, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

#[derive(Clone, Copy, Default)]
struct MorphPatch {
    before_x: [i32; 3],
    before_y: [i32; 3],
    after_x: [i32; 3],
    after_y: [i32; 3],
}

pub struct MorphingHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    patches: Vec<MorphPatch>,
    cur_x: Vec<i32>,
    cur_y: Vec<i32>,
}

fn sample_pixel(
    src: &[u8],
    sw: usize,
    sh: usize,
    width: i32,
    height: i32,
    mut u: i32,
    mut v: i32,
) -> u32 {
    if u < 0 {
        u = 0;
    } else if u >= width {
        u = width - 1;
    }
    if v < 0 {
        v = 0;
    } else if v >= height {
        v = height - 1;
    }
    row_get(px_row(src, sw, sh, v as i64), u as i64)
}

impl MorphingHandler {
    #[allow(clippy::too_many_arguments)]
    fn rasterize_patch(
        patch: &MorphPatch,
        dx0: i64,
        dy0: i64,
        dx1: i64,
        dy1: i64,
        dx2: i64,
        dy2: i64,
        width: i32,
        height: i32,
        src1: &[u8],
        s1w: usize,
        s1h: usize,
        src2: &[u8],
        s2w: usize,
        s2h: usize,
        alpha: i32,
        out: &mut [u8],
    ) {
        let den = (dy1 - dy2) * (dx0 - dx2) + (dx2 - dx1) * (dy0 - dy2);
        if den == 0 {
            return;
        }
        let mut minx = dx0.min(dx1).min(dx2);
        if minx < 0 {
            minx = 0;
        }
        let mut maxx = dx0.max(dx1).max(dx2);
        if maxx > width as i64 - 1 {
            maxx = width as i64 - 1;
        }
        let mut miny = dy0.min(dy1).min(dy2);
        if miny < 0 {
            miny = 0;
        }
        let mut maxy = dy0.max(dy1).max(dy2);
        if maxy > height as i64 - 1 {
            maxy = height as i64 - 1;
        }
        if minx > maxx || miny > maxy {
            return;
        }
        let invden = 1.0 / den as f64;
        let wu = width as usize;
        let hu = height as usize;
        for py in miny..=maxy {
            let Some(out_row) = out_row_mut(out, wu, hu, py) else {
                continue;
            };
            for px in minx..=maxx {
                let w0 = (dy1 - dy2) * (px - dx2) + (dx2 - dx1) * (py - dy2);
                let w1 = (dy2 - dy0) * (px - dx2) + (dx0 - dx2) * (py - dy2);
                let w2 = den - w0 - w1;
                if den > 0 {
                    if w0 < 0 || w1 < 0 || w2 < 0 {
                        continue;
                    }
                } else if w0 > 0 || w1 > 0 || w2 > 0 {
                    continue;
                }
                let fw0 = w0 as f64 * invden;
                let fw1 = w1 as f64 * invden;
                let fw2 = w2 as f64 * invden;
                let u1 = (fw0 * patch.before_x[0] as f64
                    + fw1 * patch.before_x[1] as f64
                    + fw2 * patch.before_x[2] as f64
                    + 0.5)
                    .floor() as i32;
                let v1 = (fw0 * patch.before_y[0] as f64
                    + fw1 * patch.before_y[1] as f64
                    + fw2 * patch.before_y[2] as f64
                    + 0.5)
                    .floor() as i32;
                let u2 = (fw0 * patch.after_x[0] as f64
                    + fw1 * patch.after_x[1] as f64
                    + fw2 * patch.after_x[2] as f64
                    + 0.5)
                    .floor() as i32;
                let v2 = (fw0 * patch.after_y[0] as f64
                    + fw1 * patch.after_y[1] as f64
                    + fw2 * patch.after_y[2] as f64
                    + 0.5)
                    .floor() as i32;
                let s1 = sample_pixel(src1, s1w, s1h, width, height, u1, v1);
                let s2 = sample_pixel(src2, s2w, s2h, width, height, u2, v2);
                row_put(out_row, px as usize, blend_packed(s1, s2, alpha));
            }
        }
    }
}

impl TransitionHandler for MorphingHandler {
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
        let alpha = (((elapsed * 255) / time) as i32).min(255);

        for i in 0..self.patches.len() {
            let p = self.patches[i];
            for v in 0..3usize {
                let k = i * 3 + v;
                let dx = (p.after_x[v] as i64 - p.before_x[v] as i64) * elapsed / time;
                let dy = (p.after_y[v] as i64 - p.before_y[v] as i64) * elapsed / time;
                self.cur_x[k] = p.before_x[v] + dx as i32;
                self.cur_y[k] = p.before_y[v] + dy as i32;
            }
        }

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        if alpha == 0 || alpha == 255 {
            let (src, sw, sh) = if alpha == 0 {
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

        for y in 0..h {
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            for x in 0..w {
                let s1 = row_get(row1, x as i64);
                let s2 = row_get(row2, x as i64);
                row_put(out_row, x, blend_packed(s1, s2, alpha));
            }
        }

        for i in 0..self.patches.len() {
            let patch = self.patches[i];
            let k = i * 3;
            let dx0 = self.cur_x[k] as i64;
            let dy0 = self.cur_y[k] as i64;
            let dx1 = self.cur_x[k + 1] as i64;
            let dy1 = self.cur_y[k + 1] as i64;
            let dx2 = self.cur_x[k + 2] as i64;
            let dy2 = self.cur_y[k + 2] as i64;
            Self::rasterize_patch(
                &patch, dx0, dy0, dx1, dy1, dx2, dy2, width, height, src1, s1w, s1h, src2,
                s2w, s2h, alpha, out,
            );
        }
    }
}

fn read_int_array(vm: &mut Vm, options: &Value, name: &str) -> Vec<i32> {
    let var = option_value(vm, options, name);
    let Value::Object(id) = var else {
        return Vec::new();
    };
    let count = vm
        .get_prop_value(&Value::Object(id), "count")
        .ok()
        .map(|v| tjs2::ops::to_integer(&v))
        .unwrap_or(0)
        .max(0) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        match vm.get_index(&Value::Object(id), &Value::Integer(i as i64)) {
            Ok(v) if !v.is_void() => out.push(tjs2::ops::to_integer(&v) as i32),
            _ => out.push(0),
        }
    }
    out
}

pub struct MorphingProvider;

impl TransitionProvider for MorphingProvider {
    fn name(&self) -> &'static str {
        "morphing"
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
        let before = read_int_array(vm, req.options, "before");
        let after = read_int_array(vm, req.options, "after");
        let tb = before.len() / 6;
        let ta = after.len() / 6;
        let numtri = tb.min(ta).min(256);
        let mut patches = Vec::with_capacity(numtri);
        for i in 0..numtri {
            let mut p = MorphPatch::default();
            for v in 0..3usize {
                let bi = i * 6 + v * 2;
                p.before_x[v] = before[bi];
                p.before_y[v] = before[bi + 1];
                p.after_x[v] = after[bi];
                p.after_y[v] = after[bi + 1];
            }
            patches.push(p);
        }
        Ok(TransitionSetup {
            handler: Box::new(MorphingHandler {
                time_ms: time,
                width: req.width as i32,
                height: req.height as i32,
                patches,
                cur_x: vec![0; numtri * 3],
                cur_y: vec![0; numtri * 3],
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
