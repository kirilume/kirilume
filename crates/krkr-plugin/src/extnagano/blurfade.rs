//! `blurfade` transition handler, ported from `plugins/extNagano/blurfade.cpp`.

use krkr_core::main::plugin::{
    option_number, option_real, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{
    blend_packed, copy_src_row, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct BlurFadeHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    exponent: f64,
    blur1x: i32,
    blur1y: i32,
    blur2x: i32,
    blur2y: i32,
    type_opt: i32,
    #[allow(dead_code)]
    pre_render: i32,
    buffer1: Vec<u32>,
    buffer2: Vec<u32>,
    scratch: Vec<u32>,
}

fn box_blur(
    width: usize,
    height: usize,
    src: &[u8],
    sw: usize,
    sh: usize,
    rx: i32,
    ry: i32,
    scratch: &mut [u32],
    dst: &mut [u32],
) {
    if width == 0 || height == 0 {
        return;
    }
    let mut inrow = vec![0u32; width];
    // Horizontal: src -> scratch
    for y in 0..height {
        let src_row = px_row(src, sw, sh, y as i64);
        for (x, slot) in inrow.iter_mut().enumerate() {
            *slot = row_get(src_row, x as i64);
        }
        let out = &mut scratch[y * width..(y + 1) * width];
        if rx <= 0 {
            out.copy_from_slice(&inrow);
            continue;
        }
        let rx = rx as usize;
        let mut lo = 0usize;
        let mut hi = rx.min(width - 1);
        let mut sa = 0i32;
        let mut sr = 0i32;
        let mut sg = 0i32;
        let mut sb = 0i32;
        for &p in inrow.iter().take(hi + 1) {
            sb += (p & 0xff) as i32;
            sg += ((p >> 8) & 0xff) as i32;
            sr += ((p >> 16) & 0xff) as i32;
            sa += ((p >> 24) & 0xff) as i32;
        }
        let mut cnt = hi - lo + 1;
        for x in 0..width {
            out[x] = (((sa / cnt as i32) as u32) << 24)
                | (((sr / cnt as i32) as u32) << 16)
                | (((sg / cnt as i32) as u32) << 8)
                | (sb / cnt as i32) as u32;
            let nlo = (x + 1).saturating_sub(rx);
            let nhi = (x + 1 + rx).min(width - 1);
            while hi < nhi {
                hi += 1;
                let p = inrow[hi];
                sb += (p & 0xff) as i32;
                sg += ((p >> 8) & 0xff) as i32;
                sr += ((p >> 16) & 0xff) as i32;
                sa += ((p >> 24) & 0xff) as i32;
            }
            while lo < nlo {
                let p = inrow[lo];
                sb -= (p & 0xff) as i32;
                sg -= ((p >> 8) & 0xff) as i32;
                sr -= ((p >> 16) & 0xff) as i32;
                sa -= ((p >> 24) & 0xff) as i32;
                lo += 1;
            }
            cnt = hi - lo + 1;
        }
    }

    // Vertical: scratch -> dst
    if ry <= 0 {
        dst[..width * height].copy_from_slice(&scratch[..width * height]);
        return;
    }
    let ry = ry as usize;
    let mut sum_a = vec![0i32; width];
    let mut sum_r = vec![0i32; width];
    let mut sum_g = vec![0i32; width];
    let mut sum_b = vec![0i32; width];
    let mut lo = 0usize;
    let mut hi = ry.min(height - 1);
    for y in lo..=hi {
        let row = &scratch[y * width..(y + 1) * width];
        for x in 0..width {
            let p = row[x];
            sum_b[x] += (p & 0xff) as i32;
            sum_g[x] += ((p >> 8) & 0xff) as i32;
            sum_r[x] += ((p >> 16) & 0xff) as i32;
            sum_a[x] += ((p >> 24) & 0xff) as i32;
        }
    }
    let mut cnt = hi - lo + 1;
    for y in 0..height {
        let out = &mut dst[y * width..(y + 1) * width];
        for x in 0..width {
            out[x] = (((sum_a[x] / cnt as i32) as u32) << 24)
                | (((sum_r[x] / cnt as i32) as u32) << 16)
                | (((sum_g[x] / cnt as i32) as u32) << 8)
                | (sum_b[x] / cnt as i32) as u32;
        }
        let nlo = (y + 1).saturating_sub(ry);
        let nhi = (y + 1 + ry).min(height - 1);
        while hi < nhi {
            hi += 1;
            let row = &scratch[hi * width..(hi + 1) * width];
            for x in 0..width {
                let p = row[x];
                sum_b[x] += (p & 0xff) as i32;
                sum_g[x] += ((p >> 8) & 0xff) as i32;
                sum_r[x] += ((p >> 16) & 0xff) as i32;
                sum_a[x] += ((p >> 24) & 0xff) as i32;
            }
        }
        while lo < nlo {
            let row = &scratch[lo * width..(lo + 1) * width];
            for x in 0..width {
                let p = row[x];
                sum_b[x] -= (p & 0xff) as i32;
                sum_g[x] -= ((p >> 8) & 0xff) as i32;
                sum_r[x] -= ((p >> 16) & 0xff) as i32;
                sum_a[x] -= ((p >> 24) & 0xff) as i32;
            }
            lo += 1;
        }
        cnt = hi - lo + 1;
    }
}

fn bilinear_blur(
    width: usize,
    height: usize,
    src: &[u8],
    sw: usize,
    sh: usize,
    rx: i32,
    ry: i32,
    scratch: &mut [u32],
    dst: &mut [u32],
) {
    if width == 0 || height == 0 {
        return;
    }
    let mut inrow = vec![0u32; width];
    let sx = (rx * 2 + 1).max(1) as usize;
    for y in 0..height {
        let src_row = px_row(src, sw, sh, y as i64);
        for (x, slot) in inrow.iter_mut().enumerate() {
            *slot = row_get(src_row, x as i64);
        }
        let out = &mut scratch[y * width..(y + 1) * width];
        if rx <= 0 {
            out.copy_from_slice(&inrow);
            continue;
        }
        for x in 0..width {
            let x0 = (x / sx) * sx;
            let x1 = (x0 + sx).min(width - 1);
            let frac = if x1 > x0 {
                ((x - x0) * 255 / (x1 - x0)) as i32
            } else {
                0
            };
            out[x] = blend_packed(inrow[x0], inrow[x1], frac);
        }
    }

    if ry <= 0 {
        dst[..width * height].copy_from_slice(&scratch[..width * height]);
        return;
    }
    let sy = (ry * 2 + 1).max(1) as usize;
    for y in 0..height {
        let y0 = (y / sy) * sy;
        let y1 = (y0 + sy).min(height - 1);
        let frac = if y1 > y0 {
            ((y - y0) * 255 / (y1 - y0)) as i32
        } else {
            0
        };
        let row0 = &scratch[y0 * width..(y0 + 1) * width];
        let row1 = &scratch[y1 * width..(y1 + 1) * width];
        let out = &mut dst[y * width..(y + 1) * width];
        for x in 0..width {
            out[x] = blend_packed(row0[x], row1[x], frac);
        }
    }
}

impl BlurFadeHandler {
    fn ensure_buffers(&mut self) {
        let n = self.width.max(0) as usize * self.height.max(0) as usize;
        if self.buffer1.len() < n {
            self.buffer1.resize(n, 0);
        }
        if self.buffer2.len() < n {
            self.buffer2.resize(n, 0);
        }
        if self.scratch.len() < n {
            self.scratch.resize(n, 0);
        }
    }

    fn generate(
        &mut self,
        src: &[u8],
        sw: usize,
        sh: usize,
        rx: i32,
        ry: i32,
        which: u8,
    ) {
        let w = self.width.max(0) as usize;
        let h = self.height.max(0) as usize;
        let Self {
            buffer1,
            buffer2,
            scratch,
            type_opt,
            ..
        } = self;
        let dst = if which == 1 { buffer1 } else { buffer2 };
        if *type_opt == 1 {
            bilinear_blur(w, h, src, sw, sh, rx, ry, scratch, dst);
        } else {
            box_blur(w, h, src, sw, sh, rx, ry, scratch, dst);
        }
    }
}

impl TransitionHandler for BlurFadeHandler {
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
        let t = (elapsed as f64 / time as f64).clamp(0.0, 1.0);
        let ff = t.powf(self.exponent);
        let alpha = ((ff * 255.0 + 0.5) as i32).clamp(0, 255);
        let g = 1.0 - ff;
        let cur1x = (self.blur1x as f64 * ff + 0.5) as i32;
        let cur1y = (self.blur1y as f64 * ff + 0.5) as i32;
        let cur2x = (self.blur2x as f64 * g + 0.5) as i32;
        let cur2y = (self.blur2y as f64 * g + 0.5) as i32;

        let wu = w;
        let hu = h;
        if alpha == 0 || alpha == 255 {
            let src = if alpha == 0 { f.src1 } else { f.src2 };
            let (sw, sh) = if alpha == 0 {
                (f.src1_w, f.src1_h)
            } else {
                (f.src2_w, f.src2_h)
            };
            let out = &mut f.out;
            for y in 0..hu {
                if let Some(out_row) = out_row_mut(out, wu, hu, y as i64) {
                    let src_row = px_row(src, sw, sh, y as i64);
                    copy_src_row(src_row, out_row, wu);
                }
            }
            return;
        }

        let need1 = alpha > 0 && (cur1x > 0 || cur1y > 0);
        let need2 = alpha < 255 && (cur2x > 0 || cur2y > 0);
        if need1 || need2 {
            self.ensure_buffers();
        }
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        if need1 {
            self.generate(src1, s1w, s1h, cur1x, cur1y, 1);
        }
        if need2 {
            self.generate(src2, s2w, s2h, cur2x, cur2y, 2);
        }
        let use_blur1 = need1;
        let use_blur2 = need2;
        let out = &mut f.out;
        for y in 0..hu {
            let Some(out_row) = out_row_mut(out, wu, hu, y as i64) else {
                continue;
            };
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            for x in 0..wu {
                let s1 = if use_blur1 {
                    self.buffer1[y * wu + x]
                } else {
                    row_get(row1, x as i64)
                };
                let s2 = if use_blur2 {
                    self.buffer2[y * wu + x]
                } else {
                    row_get(row2, x as i64)
                };
                row_put(out_row, x, blend_packed(s1, s2, alpha));
            }
        }
    }
}

pub struct BlurFadeProvider;

impl TransitionProvider for BlurFadeProvider {
    fn name(&self) -> &'static str {
        "blurfade"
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
        let mut blur1x = 0i64;
        let mut blur1y = 0i64;
        let mut blur2x = 0i64;
        let mut blur2y = 0i64;
        if let Some(v) = option_number(vm, req.options, "blur1") {
            blur1x = v;
            blur1y = v;
        }
        if let Some(v) = option_number(vm, req.options, "blur2") {
            blur2x = v;
            blur2y = v;
        }
        if let Some(v) = option_number(vm, req.options, "blur1x") {
            blur1x = v;
        }
        if let Some(v) = option_number(vm, req.options, "blur1y") {
            blur1y = v;
        }
        if let Some(v) = option_number(vm, req.options, "blur2x") {
            blur2x = v;
        }
        if let Some(v) = option_number(vm, req.options, "blur2y") {
            blur2y = v;
        }
        let type_opt = option_number(vm, req.options, "type").unwrap_or(0) as i32;
        let pre_render = option_number(vm, req.options, "prerender").unwrap_or(0) as i32;
        let mut exponent = option_real(vm, req.options, "exponent").unwrap_or(1.0);
        if exponent <= 0.0 {
            exponent = 1.0;
        }
        let width = req.width as i32;
        let height = req.height as i32;
        let mut blur1x = blur1x as i32;
        let mut blur1y = blur1y as i32;
        let mut blur2x = blur2x as i32;
        let mut blur2y = blur2y as i32;
        if blur1x < 0 || blur1x >= width / 2 {
            blur1x = 0;
        }
        if blur1y < 0 || blur1y >= height / 2 {
            blur1y = 0;
        }
        if blur2x < 0 || blur2x >= width / 2 {
            blur2x = 0;
        }
        if blur2y < 0 || blur2y >= height / 2 {
            blur2y = 0;
        }
        Ok(TransitionSetup {
            handler: Box::new(BlurFadeHandler {
                time_ms: time,
                width,
                height,
                exponent,
                blur1x,
                blur1y,
                blur2x,
                blur2y,
                type_opt,
                pre_render,
                buffer1: Vec::new(),
                buffer2: Vec::new(),
                scratch: Vec::new(),
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
