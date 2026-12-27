//! `imagewipe` transition handler, ported from `plugins/extNagano/imagewipe.cpp`.

use krkr_core::main::plugin::{
    option_number, TransitionFrame, TransitionHandler, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::extnagano::rule::RuleImage;
use crate::transition_util::{
    blend_packed, out_row_mut, px_row, row_get, row_put, START_FAILED,
};

pub struct ImageWipeHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    dir: i32,
    rule: RuleImage,
    rule_edge: Vec<i32>,
}

impl ImageWipeHandler {
    fn new(time_ms: i64, width: i32, height: i32, dir: i32, rule: RuleImage) -> Self {
        let mut rule_edge = vec![0i32; height.max(0) as usize];
        let rule_width = rule.width;
        for row in 0..height.max(0) {
            let mut edge = rule_width / 2;
            let mut rrow = row;
            if rule.height > 0 && rrow >= rule.height {
                rrow = rule.height - 1;
            }
            if let Some(rule_row) = rule.row(rrow) {
                for col in 0..rule_width as usize {
                    if (rule_row.get(col).copied().unwrap_or(0) >> 24) > 0xf0 {
                        edge = col as i32;
                    }
                }
            }
            rule_edge[row as usize] = edge;
        }
        ImageWipeHandler {
            time_ms,
            width,
            height,
            dir,
            rule,
            rule_edge,
        }
    }
}

impl TransitionHandler for ImageWipeHandler {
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
        let span = width as i64 + self.rule.width as i64;
        let num = if self.dir == 0 {
            elapsed
        } else {
            time - elapsed
        };
        let th = span * num / time - self.rule.width as i64;

        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;
        let rule_width = self.rule.width;
        let rule_height = self.rule.height;

        for y in 0..height {
            let edge = if y >= 0 && y < height {
                self.rule_edge[y as usize]
            } else {
                rule_width / 2
            };
            let mut rrow = y;
            if rule_height > 0 && rrow >= rule_height {
                rrow = rule_height - 1;
            }
            if rrow < 0 {
                rrow = 0;
            }
            let rule_row = self.rule.row(rrow);
            let row1 = px_row(src1, s1w, s1h, y as i64);
            let row2 = px_row(src2, s2w, s2h, y as i64);
            let Some(out_row) = out_row_mut(out, w, h, y as i64) else {
                continue;
            };
            let (left_row, right_row) = if self.dir == 0 {
                (row2, row1)
            } else {
                (row1, row2)
            };
            let band_end = th + edge as i64;
            for c in 0..width {
                let ci = c as i64;
                let left_px = row_get(left_row, ci);
                let v = if ci < th {
                    left_px
                } else if ci < band_end {
                    let rcol = ci - th;
                    if let Some(rule_row) = rule_row {
                        if rcol >= 0 && rcol < rule_width as i64 {
                            let rp = rule_row.get(rcol as usize).copied().unwrap_or(0);
                            let opa = (rp >> 24) as i32;
                            blend_packed(left_px, rp, opa)
                        } else {
                            left_px
                        }
                    } else {
                        left_px
                    }
                } else {
                    row_get(right_row, ci)
                };
                row_put(out_row, c as usize, v);
            }
        }
    }
}

pub struct ImageWipeProvider;

impl TransitionProvider for ImageWipeProvider {
    fn name(&self) -> &'static str {
        "imagewipe"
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
        let rule = RuleImage::from_options_with_min_height(vm, req, req.height as i32)?;
        let dir = option_number(vm, req.options, "dir").unwrap_or(0) as i32;
        let width = req.width as i32;
        let height = req.height as i32;
        Ok(TransitionSetup {
            handler: Box::new(ImageWipeHandler::new(time, width, height, dir, rule)),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
