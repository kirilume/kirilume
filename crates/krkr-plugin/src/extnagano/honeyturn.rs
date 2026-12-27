//! `honeyturn` transition handler, ported from `plugins/extNagano/honeyturn.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{out_row_mut, px_row, row_get, row_put, START_FAILED};

const HONEY_MAX_DELAY: i32 = 192;
const HONEY_STEPS: i32 = 64;
const M_SQRT3: f64 = 1.7320508075688772;
const M_SQRT2: f64 = 1.4142135623730951;

#[derive(Clone, Copy)]
struct HoneyCell {
    cx: i32,
    cy: i32,
    half: i32,
    delay: i32,
}

pub struct HoneyTurnHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    size: i32,
    twist: i32,
    dir: i32,
    map: Vec<HoneyCell>,
}

impl HoneyTurnHandler {
    fn new(time_ms: i64, width: i32, height: i32, mut size: i32, twist: i32, order: i32, dir: i32) -> Self {
        let w = width.max(0) as usize;
        let h = height.max(0) as usize;
        if size < 4 {
            size = 4;
        }
        let mut map = vec![
            HoneyCell {
                cx: 0,
                cy: 0,
                half: 1,
                delay: 0,
            };
            w * h
        ];
        let s = size as f64;
        let sq3 = M_SQRT3;
        let half_w = s * sq3 * 0.5;
        let (odx, ody, radial) = match order {
            1 => (-1.0, 1.0, false),
            2 => (0.0, 1.0, false),
            3 => (1.0, 1.0, false),
            4 => (-1.0, 0.0, false),
            5 => (0.0, 0.0, true),
            6 => (1.0, 0.0, false),
            7 => (-1.0, -1.0, false),
            8 => (0.0, -1.0, false),
            9 => (1.0, -1.0, false),
            _ => (0.0, 1.0, false),
        };
        let mut naxis = (if odx != 0.0 { 1.0 } else { 0.0 })
            + (if ody != 0.0 { 1.0 } else { 0.0 });
        if naxis < 1.0 {
            naxis = 1.0;
        }
        let inv_w = if width > 1 {
            1.0 / (width - 1) as f64
        } else {
            0.0
        };
        let inv_h = if height > 1 {
            1.0 / (height - 1) as f64
        } else {
            0.0
        };
        for y in 0..height {
            for x in 0..width {
                let aq = (sq3 / 3.0 * x as f64 - 1.0 / 3.0 * y as f64) / s;
                let ar = (2.0 / 3.0 * y as f64) / s;
                let cxq = aq;
                let czq = ar;
                let cyq = -cxq - czq;
                let mut rx = (cxq + 0.5).floor();
                let mut ry = (cyq + 0.5).floor();
                let mut rz = (czq + 0.5).floor();
                let dx = (rx - cxq).abs();
                let dy2 = (ry - cyq).abs();
                let dz = (rz - czq).abs();
                if dx > dy2 && dx > dz {
                    rx = -ry - rz;
                } else if dy2 > dz {
                    ry = -rx - rz;
                } else {
                    rz = -rx - ry;
                }
                let fq = rx;
                let fr = rz;
                let dcx = s * sq3 * (fq + fr * 0.5);
                let dcy = s * 1.5 * fr;
                let cx = (dcx + 0.5) as i32;
                let cy = (dcy + 0.5) as i32;

                let ady = (y as f64 - dcy).abs();
                let hh = if ady <= s * 0.5 {
                    half_w
                } else if ady <= s {
                    half_w * (s - ady) / (s * 0.5)
                } else {
                    0.0
                };
                let mut half = (hh + 0.5) as i32;
                if half < 1 {
                    half = 1;
                }

                let nx = cx as f64 * inv_w;
                let ny = cy as f64 * inv_h;
                let p = if radial {
                    let ex = (nx - 0.5) * 2.0;
                    let ey = (ny - 0.5) * 2.0;
                    let p = (ex * ex + ey * ey).sqrt() / M_SQRT2;
                    p.min(1.0)
                } else {
                    let px = if odx > 0.0 {
                        nx
                    } else if odx < 0.0 {
                        1.0 - nx
                    } else {
                        0.0
                    };
                    let py = if ody > 0.0 {
                        ny
                    } else if ody < 0.0 {
                        1.0 - ny
                    } else {
                        0.0
                    };
                    (px + py) / naxis
                };
                let delay = ((p * HONEY_MAX_DELAY as f64 + 0.5) as i32)
                    .clamp(0, HONEY_MAX_DELAY);
                map[y as usize * w + x as usize] = HoneyCell {
                    cx,
                    cy,
                    half,
                    delay,
                };
            }
        }
        HoneyTurnHandler {
            time_ms,
            width,
            height,
            size,
            twist,
            dir,
            map,
        }
    }
}

impl TransitionHandler for HoneyTurnHandler {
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
        let phase_g = if elapsed >= time {
            255
        } else {
            ((elapsed * 255) / time) as i32
        };
        let twist_scale = self.twist as f64 / self.size as f64;
        let dir_left = self.dir == 1 || self.dir == 4 || self.dir == 7;

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;
        for y in 0..height {
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let map_row = &self.map[y as usize * w..(y as usize + 1) * w];
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            for c in 0..width {
                let cell = map_row[c as usize];
                let lp = phase_g - cell.delay;
                let v = if lp <= 0 {
                    row_get(row1, c as i64)
                } else if lp >= HONEY_STEPS - 1 {
                    row_get(row2, c as i64)
                } else {
                    let (src_row, vis) = if lp < HONEY_STEPS / 2 {
                        (row1, (HONEY_STEPS / 2 - lp) as f64 / (HONEY_STEPS / 2) as f64)
                    } else {
                        (
                            row2,
                            (lp - (HONEY_STEPS / 2 - 1)) as f64
                                / (HONEY_STEPS / 2) as f64,
                        )
                    };
                    let vis_half = cell.half as f64 * vis;
                    if vis_half < 0.5 {
                        0
                    } else {
                        let mut rel = c as f64 - cell.cx as f64;
                        if dir_left {
                            rel = -rel;
                        }
                        if rel < -vis_half || rel > vis_half {
                            0
                        } else {
                            let mut src_rel = rel * cell.half as f64 / vis_half;
                            src_rel += twist_scale * ((y - cell.cy) as f64) * (1.0 - vis);
                            let src_x = cell.cx
                                + (src_rel + if src_rel >= 0.0 { 0.5 } else { -0.5 }) as i32;
                            if src_x < 0 || src_x >= width {
                                0
                            } else {
                                row_get(src_row, src_x as i64)
                            }
                        }
                    }
                };
                row_put(out_row, c as usize, v);
            }
        }
    }
}

pub struct HoneyTurnProvider;

impl TransitionProvider for HoneyTurnProvider {
    fn name(&self) -> &'static str {
        "honeyturn"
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
        let mut size = option_number(vm, req.options, "size").unwrap_or(40) as i32;
        let twist = option_number(vm, req.options, "twist").unwrap_or(0) as i32;
        let order = option_number(vm, req.options, "order").unwrap_or(2) as i32;
        let dir = option_number(vm, req.options, "dir").unwrap_or(6) as i32;
        if size < 1 {
            size = 1;
        }
        Ok(TransitionSetup {
            handler: Box::new(HoneyTurnHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                size,
                twist,
                order,
                dir,
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
