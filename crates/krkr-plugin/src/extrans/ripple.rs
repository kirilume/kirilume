//! `ripple` transition handler, ported from `plugins/extrans/ripple.cpp`.

use std::sync::{Arc, Mutex, OnceLock};

use krkr_core::main::plugin::{
    option_number, option_real, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED};

const RIPPLE_DIR_PREC: i32 = 32;
const RIPPLE_DRIFT_PREC: i32 = 4;
const M_PI_RIPPLE: f64 = 3.14159263589793238462;

#[derive(Clone)]
pub struct RippleTable {
    pub width: i32,
    pub height: i32,
    pub center_x: i32,
    pub center_y: i32,
    pub ripple_width: i32,
    pub roundness_bits: u32,
    pub max_drift: i32,
    pub map_width: usize,
    pub map_height: usize,
    pub displace: Vec<u16>,
    pub drift: Vec<u16>,
}

fn round_away_f32(v: f32) -> i32 {
    (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32
}

impl RippleTable {
    pub fn new(
        width: i32,
        height: i32,
        center_x: i32,
        center_y: i32,
        ripple_width: i32,
        roundness: f32,
        max_drift: i32,
    ) -> Self {
        let map_width = (if center_x < (width >> 1) {
            width - center_x
        } else {
            center_x
        })
        .max(0) as usize;
        let map_height = (if center_y < (height >> 1) {
            height - center_y
        } else {
            center_y
        })
        .max(0) as usize;

        let mut displace = vec![0u16; map_width * map_height];
        let ripple_mask = ripple_width - 1;
        let dir_scale = (1.0 / (M_PI_RIPPLE / 2.0)) * RIPPLE_DIR_PREC as f64;
        for y in 0..map_height {
            let yy = (y as f32 + 0.5) * roundness;
            let fac = (1.0f64 / yy as f64) as f32;
            for x in 0..map_width {
                let xx = x as f32 + 0.5;
                let dir = ((xx * fac) as f64).atan() * dir_scale;
                let dir = dir as i32;
                let dist = ((xx * xx + yy * yy).sqrt() as i32) & ripple_mask;
                displace[y * map_width + x] = (dist * RIPPLE_DIR_PREC + dir) as u16;
            }
        }

        let rw = ripple_width as usize;
        let rcp_rw = (1.0f64 / ripple_width as f64) as f32;
        let mut rippleform = vec![0i32; rw];
        for (w, slot) in rippleform.iter_mut().enumerate() {
            let rad: f32 = ((w as f32 * rcp_rw) as f64 * (M_PI_RIPPLE * -2.0)) as f32;
            let s1 = (rad as f64).sin();
            let s2 = ((rad * 2.0 - 2.0) as f64).sin();
            let mut s = ((s1 + s2 * 0.2) / 1.19) as f32;
            s *= s;
            if s < -1.0 {
                s = -1.0;
            }
            if s > 1.0 {
                s = 1.0;
            }
            *slot = round_away_f32(s * 2048.0);
        }

        let dir_prec = RIPPLE_DIR_PREC as usize;
        let mut cos_table = vec![0i32; dir_prec];
        let mut sin_table = vec![0i32; dir_prec];
        for w in 0..dir_prec {
            let fdir = (M_PI_RIPPLE * 0.5
                - (w as f32 + 0.5) as f64 * ((1.0 / dir_prec as f64) * (M_PI_RIPPLE / 2.0)))
                as f32;
            let cv = ((fdir as f64).cos() * 2048.0) as f32;
            let sv = ((fdir as f64).sin() * 2048.0) as f32;
            cos_table[w] = round_away_f32(cv);
            sin_table[w] = round_away_f32(sv);
        }

        let drift_rows = (max_drift * RIPPLE_DRIFT_PREC).max(0) as usize;
        let row_stride = rw * 2 * dir_prec;
        let mut drift = vec![0u16; drift_rows * row_stride];
        for d in 0..drift_rows {
            let fdrift = ((d as i32) << 10) / RIPPLE_DRIFT_PREC;
            let row = d * row_stride;
            for w in 0..rw {
                let fd = (rippleform[w] * fdrift) >> 10;
                for dir in 0..dir_prec {
                    let xd = (cos_table[dir] * fd) >> 11;
                    let yd = (sin_table[dir] * fd) >> 11;
                    let xb = ((xd >> 11) as i8) as i32;
                    let yb = ((yd >> 11) as i8) as i32;
                    let val = ((xb << 8) + yb) as u16;
                    drift[row + w * dir_prec + dir] = val;
                    drift[row + w * dir_prec + rw * dir_prec + dir] = val;
                }
            }
        }

        RippleTable {
            width,
            height,
            center_x,
            center_y,
            ripple_width,
            roundness_bits: roundness.to_bits(),
            max_drift,
            map_width,
            map_height,
            displace,
            drift,
        }
    }
}

fn ripple_table_cache() -> &'static Mutex<Vec<Arc<RippleTable>>> {
    static CACHE: OnceLock<Mutex<Vec<Arc<RippleTable>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn clear_table_cache() {
    let mut cache = ripple_table_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.clear();
}

fn get_ripple_table(
    width: i32,
    height: i32,
    center_x: i32,
    center_y: i32,
    ripple_width: i32,
    roundness: f32,
    max_drift: i32,
) -> Arc<RippleTable> {
    let bits = roundness.to_bits();
    {
        let mut cache = ripple_table_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = cache.iter().position(|t| {
            t.width == width
                && t.height == height
                && t.center_x == center_x
                && t.center_y == center_y
                && t.ripple_width == ripple_width
                && t.roundness_bits == bits
                && t.max_drift == max_drift
        }) {
            let table = cache.remove(pos);
            cache.insert(0, table.clone());
            return table;
        }
    }
    let table = Arc::new(RippleTable::new(
        width,
        height,
        center_x,
        center_y,
        ripple_width,
        roundness,
        max_drift,
    ));
    let mut cache = ripple_table_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.insert(0, table.clone());
    cache.truncate(4);
    table
}

pub struct RippleHandler {
    pub time_ms: i64,
    pub table: Arc<RippleTable>,
    pub speed: f32,
}

impl TransitionHandler for RippleHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let t = self.table.clone();
        let width = t.width;
        let height = t.height;
        let rw = t.ripple_width;
        if width <= 0 || height <= 0 || rw <= 0 || t.map_width == 0 || t.map_height == 0 {
            return;
        }
        let time = self.time_ms.max(2);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let blend_ratio = (((cur_time * 255) / time).min(255)) as i32;

        let phase_raw = (self.speed as f64
            * ((1.0 / (M_PI_RIPPLE * 2.0)) * (1.0 / 1000.0))
            * cur_time as f64
            * rw as f64) as i32
            % rw;
        let phase = if phase_raw < 0 { 0 } else { phase_raw };
        let phase = rw - phase - 1;

        let s = ((M_PI_RIPPLE * cur_time as f64) / time as f64).sin() as f32;
        let max_drift_total = t.max_drift * RIPPLE_DRIFT_PREC;
        let mut drift = (s * t.max_drift as f32 * RIPPLE_DRIFT_PREC as f32) as i32;
        if drift < 0 {
            drift = 0;
        }
        if max_drift_total > 0 && drift >= max_drift_total {
            drift = max_drift_total - 1;
        }
        if max_drift_total <= 0 {
            drift = 0;
        }

        let wu = width as usize;
        let hu = height as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        let dir_prec = RIPPLE_DIR_PREC as usize;
        let rwu = rw as usize;
        let row_stride = rwu * 2 * dir_prec;
        let has_drift = !t.drift.is_empty();
        let drift_off = if has_drift {
            drift as usize * row_stride + phase.max(0) as usize * dir_prec
        } else {
            0
        };

        let rows1: Vec<Option<&[u8]>> = (0..height)
            .map(|y| px_row(src1, s1w, s1h, y as i64))
            .collect();
        let rows2: Vec<Option<&[u8]>> = (0..height)
            .map(|y| px_row(src2, s2w, s2h, y as i64))
            .collect();

        let w64 = width as i64;
        let h64 = height as i64;
        let cx = t.center_x;
        let cy = t.center_y;
        for y in 0..height {
            let (ty, ysign) = if y < cy {
                (cy - 1 - y, 1i64)
            } else {
                (y - cy, -1i64)
            };
            let ty = ty as usize;
            let Some(out_row) = out_row_mut(out, wu, hu, y as i64) else {
                continue;
            };
            for x in 0..width {
                let (tx, xsign) = if x < cx {
                    (cx - 1 - x, 1i64)
                } else {
                    (x - cx, -1i64)
                };
                let tx = tx as usize;
                let disp = t.displace[ty * t.map_width + tx] as usize;
                let n = if has_drift && drift_off + disp < t.drift.len() {
                    t.drift[drift_off + disp] as i32
                } else {
                    0
                };
                let dx = (((n >> 8) as u8) as i8) as i64;
                let dy = ((n as u8) as i8) as i64;
                let mut sx = x as i64 + xsign * dx;
                let mut sy = y as i64 + ysign * dy;
                if sx < 0 {
                    sx = -sx;
                }
                if sy < 0 {
                    sy = -sy;
                }
                if sx >= w64 {
                    sx = w64 - 1 - (sx - w64);
                }
                if sy >= h64 {
                    sy = h64 - 1 - (sy - h64);
                }
                sx = sx.clamp(0, w64 - 1);
                sy = sy.clamp(0, h64 - 1);
                let pa = row_get(rows1[sy as usize], sx);
                let pb = row_get(rows2[sy as usize], sx);
                let px = blend_packed(pa, pb, blend_ratio);
                row_put(out_row, x as usize, px);
            }
        }
    }
}

pub struct RippleProvider;

impl TransitionProvider for RippleProvider {
    fn name(&self) -> &'static str {
        "ripple"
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
        let mut center_x = req.width >> 1;
        let mut center_y = req.height >> 1;
        let mut ripple_width = 128i64;
        let mut roundness = 1.0f64;
        let mut speed = 6.0f64;
        let mut max_drift = 24i64;

        if let Some(v) = option_number(vm, req.options, "centerx") {
            center_x = v;
        }
        if let Some(v) = option_number(vm, req.options, "centery") {
            center_y = v;
        }
        if center_x < 0 || center_y < 0 || center_x >= req.width || center_y >= req.height {
            return Err(TjsThrow::error(
                "centerx and centery cannot be out of the image",
            ));
        }
        if let Some(v) = option_number(vm, req.options, "rwidth") {
            ripple_width = v;
        }
        if ripple_width != 16 && ripple_width != 32 && ripple_width != 64 && ripple_width != 128 {
            return Err(TjsThrow::error("rwidth must be 16, 32, 64 or 128"));
        }
        if let Some(v) = option_real(vm, req.options, "roundness") {
            roundness = v;
        }
        if roundness <= 0.0 {
            return Err(TjsThrow::error(
                "roundness cannot be nagative or equal to 0",
            ));
        }
        if let Some(v) = option_real(vm, req.options, "speed") {
            speed = v;
        }
        if let Some(v) = option_number(vm, req.options, "maxdrift") {
            max_drift = v;
        }
        if max_drift < 0 || max_drift >= 128 {
            return Err(TjsThrow::error(
                "maxdrift cannot be nagative or larger than 127",
            ));
        }
        if max_drift >= req.width || max_drift >= req.height {
            return Err(TjsThrow::error(
                "maxdrift must be lesser than both image width and height",
            ));
        }
        let table = get_ripple_table(
            req.width as i32,
            req.height as i32,
            center_x as i32,
            center_y as i32,
            ripple_width as i32,
            roundness as f32,
            max_drift as i32,
        );
        Ok(TransitionSetup {
            handler: Box::new(RippleHandler {
                time_ms: time,
                table,
                speed: speed as f32,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
