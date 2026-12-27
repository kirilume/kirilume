//! Core transition handler providers (the original `TVPTrans.cpp` defaults):
//! `crossfade`, `universal` and `scroll`. They register into the plugin
//! transition-provider table just like external plugins do.

use std::sync::Arc;

use tjs2::{TjsThrow, Value, Vm};

use crate::classes::layer_methods::read_image_storage;
use crate::render::layer_blend::crossfade_packed;
use crate::main::plugin::{
    option_number, option_string, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use crate::filesystem::storage::decode_image_bytes;

#[derive(Clone)]
pub struct RuleData {
    pub w: usize,
    pub h: usize,
    pub gray: Vec<u8>,
}

fn load_rule_data(vm: &mut Vm, name: &str, tw: usize, th: usize) -> Result<RuleData, TjsThrow> {
    let data = read_image_storage(vm, name)
        .ok_or_else(|| TjsThrow::error(format!("Cannot load rule graphics {}", name)))?;
    let img = match crate::main::host::host_handle(vm) {
        Some(h) => {
            let r = h.borrow().storage.decode_image_bytes(&data);
            r
        }
        None => decode_image_bytes(&data),
    }
    .map_err(|_| TjsThrow::error(format!("Cannot load rule graphics {}", name)))?;
    let sw = img.width.max(1) as usize;
    let sh = img.height.max(1) as usize;
    let tw = tw.max(1);
    let th = th.max(1);
    let mut gray = vec![0u8; tw * th];
    for y in 0..th {
        let sy = (y * sh / th).min(sh - 1);
        for x in 0..tw {
            let sx = (x * sw / tw).min(sw - 1);
            let i = (sy * sw + sx) * 4;
            let r = img.pixels[i] as u32;
            let g = img.pixels[i + 1] as u32;
            let b = img.pixels[i + 2] as u32;
            gray[y * tw + x] = ((r * 299 + g * 587 + b * 114) / 1000).min(255) as u8;
        }
    }
    Ok(RuleData { w: tw, h: th, gray })
}

fn check_sizes(req: &TransitionRequest<'_>) -> Result<(), TjsThrow> {
    if req.width != req.src_width || req.height != req.src_height {
        return Err(TjsThrow::error(format!(
            "Transition layer size mismatch {}x{} and {}x{}",
            req.src_width, req.src_height, req.width, req.height
        )));
    }
    Ok(())
}

fn require_time(vm: &mut Vm, options: &Value) -> Result<i64, TjsThrow> {
    let mut time = option_number(vm, options, "time")
        .ok_or_else(|| TjsThrow::error("Specify option time"))?;
    if time < 2 {
        time = 2;
    }
    Ok(time)
}

// ---------------------------------------------------------------------------
// crossfade
// ---------------------------------------------------------------------------

struct CrossFadeHandler {
    layer_type: i64,
}

impl TransitionHandler for CrossFadeHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let phase = f.phase.clamp(0, 255) as u32;
        let sw = f.width;
        let sh = f.height;
        let layer_type = self.layer_type;
        if sw == 0 || sh == 0 {
            return;
        }
        let stride1 = f.src1_w * 4;
        let stride2 = f.src2_w * 4;
        let out_ok = f.out.len() >= sw * sh * 4;
        let fast = f.src1_w == sw
            && f.src2_w == sw
            && f.src1_h >= sh
            && f.src2_h >= sh
            && f.src1.len() >= sw * sh * 4
            && f.src2.len() >= sw * sh * 4
            && out_ok;
        if fast {
            let row_bytes = sw * 4;
            for ly in 0..sh {
                let s1 = &f.src1[ly * row_bytes..ly * row_bytes + row_bytes];
                let s2 = &f.src2[ly * row_bytes..ly * row_bytes + row_bytes];
                let out = &mut f.out[ly * row_bytes..ly * row_bytes + row_bytes];
                for x in 0..sw {
                    let o = x * 4;
                    let a = u32::from_le_bytes([s1[o], s1[o + 1], s1[o + 2], s1[o + 3]]);
                    let b = u32::from_le_bytes([s2[o], s2[o + 1], s2[o + 2], s2[o + 3]]);
                    let r = crossfade_packed(a, b, phase, layer_type);
                    out[o..o + 4].copy_from_slice(&r.to_le_bytes());
                }
            }
            return;
        }
        // General path (different source strides or truncated buffers).
        for ly in 0..sh {
            let row1 = ly * stride1;
            let row2 = ly * stride2;
            for lx in 0..sw {
                let o = (ly * sw + lx) * 4;
                if o + 4 > f.out.len() {
                    continue;
                }
                let i1 = row1 + lx * 4;
                let i2 = row2 + lx * 4;
                let a = if ly < f.src1_h && lx < f.src1_w && i1 + 4 <= f.src1.len() {
                    u32::from_le_bytes([
                        f.src1[i1],
                        f.src1[i1 + 1],
                        f.src1[i1 + 2],
                        f.src1[i1 + 3],
                    ])
                } else {
                    0
                };
                let b = if ly < f.src2_h && lx < f.src2_w && i2 + 4 <= f.src2.len() {
                    u32::from_le_bytes([
                        f.src2[i2],
                        f.src2[i2 + 1],
                        f.src2[i2 + 2],
                        f.src2[i2 + 3],
                    ])
                } else {
                    0
                };
                let r = crossfade_packed(a, b, phase, layer_type);
                f.out[o..o + 4].copy_from_slice(&r.to_le_bytes());
            }
        }
    }
}

pub struct CrossFadeProvider;

impl TransitionProvider for CrossFadeProvider {
    fn name(&self) -> &'static str {
        "crossfade"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        check_sizes(req)?;
        let time = require_time(vm, req.options)?;
        Ok(TransitionSetup {
            handler: Box::new(CrossFadeHandler {
                layer_type: req.layer_type,
            }),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}

// ---------------------------------------------------------------------------
// universal
// ---------------------------------------------------------------------------

struct UniversalHandler {
    layer_type: i64,
    vague: i64,
    rule: RuleData,
}

impl TransitionHandler for UniversalHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let sw = f.width;
        let sh = f.height;
        if sw == 0 || sh == 0 {
            return;
        }
        let phase = f.phase;
        let vague = self.vague.max(1);
        let mut table = [0u32; 256];
        let phasemax = phase;
        let p0 = phase - vague;
        for (i, slot) in table.iter_mut().enumerate() {
            let i = i as i64;
            if i < p0 {
                *slot = 255;
            } else if i >= phasemax {
                *slot = 0;
            } else {
                let tmp = (255 - ((i - p0) * 255 / vague)).clamp(0, 255);
                *slot = tmp as u32;
            }
        }
        let layer_type = self.layer_type;
        let out_ok = f.out.len() >= sw * sh * 4;
        let row_rule_direct = self.rule.w == sw && self.rule.h == sh;
        let fast_src =
            f.src1_w == sw && f.src2_w == sw && f.src1_h >= sh && f.src2_h >= sh;
        if fast_src && out_ok {
            let row_bytes = sw * 4;
            // 16.16 fixed-point rule-column stepping when the rule size differs.
            let rule_step = if self.rule.w > 0 {
                ((self.rule.w as i64) << 16) / sw as i64
            } else {
                0
            };
            for ly in 0..sh {
                let s1 = &f.src1[ly * row_bytes..ly * row_bytes + row_bytes];
                let s2 = &f.src2[ly * row_bytes..ly * row_bytes + row_bytes];
                let out = &mut f.out[ly * row_bytes..ly * row_bytes + row_bytes];
                let rule_row = if row_rule_direct {
                    &self.rule.gray[ly * sw..ly * sw + sw]
                } else if self.rule.w > 0 && self.rule.h > 0 {
                    let ry = (ly * self.rule.h / sh).min(self.rule.h - 1);
                    &self.rule.gray[ry * self.rule.w..ry * self.rule.w + self.rule.w]
                } else {
                    &[]
                };
                let direct = rule_row.len() == sw;
                let mut rx = 0i64;
                for x in 0..sw {
                    let g = if direct {
                        rule_row[x] as usize
                    } else if rule_row.is_empty() {
                        0
                    } else {
                        let idx = ((rx >> 16) as usize).min(self.rule.w - 1);
                        rule_row[idx] as usize
                    };
                    let opa = table[g & 0xff];
                    let o = x * 4;
                    let a = u32::from_le_bytes([s1[o], s1[o + 1], s1[o + 2], s1[o + 3]]);
                    let b = u32::from_le_bytes([s2[o], s2[o + 1], s2[o + 2], s2[o + 3]]);
                    let r = crossfade_packed(a, b, opa, layer_type);
                    out[o..o + 4].copy_from_slice(&r.to_le_bytes());
                    rx += rule_step;
                }
            }
            return;
        }
        // General path (different source strides or truncated buffers).
        for ly in 0..sh {
            for lx in 0..sw {
                let o = (ly * sw + lx) * 4;
                if o + 4 > f.out.len() {
                    continue;
                }
                let pa = f.px1(lx as i64, ly as i64);
                let pb = f.px2(lx as i64, ly as i64);
                let g = if self.rule.w > 0 && self.rule.h > 0 {
                    let x = (lx * self.rule.w / sw.max(1)).min(self.rule.w - 1);
                    let y = (ly * self.rule.h / sh.max(1)).min(self.rule.h - 1);
                    self.rule.gray[y * self.rule.w + x] as usize
                } else {
                    0
                };
                let opa = table[g & 0xff];
                let a = u32::from_le_bytes(pa);
                let b = u32::from_le_bytes(pb);
                let r = crossfade_packed(a, b, opa, layer_type);
                f.out[o..o + 4].copy_from_slice(&r.to_le_bytes());
            }
        }
    }
}

pub struct UniversalProvider;

impl TransitionProvider for UniversalProvider {
    fn name(&self) -> &'static str {
        "universal"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        check_sizes(req)?;
        let time = require_time(vm, req.options)?;
        let vague = option_number(vm, req.options, "vague").unwrap_or(64);
        let rule_name = option_string(vm, req.options, "rule")
            .ok_or_else(|| TjsThrow::error("Specify option rule"))?;
        let tw = req.width.max(0) as usize;
        let th = req.height.max(0) as usize;
        let rule = load_rule_data(vm, &rule_name, tw, th)?;
        Ok(TransitionSetup {
            handler: Box::new(UniversalHandler {
                layer_type: req.layer_type,
                vague,
                rule,
            }),
            phase_max: 255 + vague,
            time_ms: time,
            exchange: true,
        })
    }
}

// ---------------------------------------------------------------------------
// scroll
// ---------------------------------------------------------------------------

struct ScrollHandler {
    from: i64,
    stay: i64,
}

impl TransitionHandler for ScrollHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let sw = f.width;
        let sh = f.height;
        let imagewidth = sw as i64;
        let imageheight = sh as i64;
        let phase = f.phase;
        let from = self.from;
        let stay = self.stay;
        let (mut src1left, mut src1top, mut src2left, mut src2top) = (0i64, 0i64, 0i64, 0i64);
        match from {
            0 => {
                if stay == 0 {
                    src1left = phase;
                    src2left = phase - imagewidth;
                } else if stay == 1 {
                    src2left = phase - imagewidth;
                } else {
                    src1left = phase;
                }
            }
            1 => {
                if stay == 0 {
                    src1top = phase;
                    src2top = phase - imageheight;
                } else if stay == 1 {
                    src2top = phase - imageheight;
                } else {
                    src1top = phase;
                }
            }
            2 => {
                if stay == 0 {
                    src1left = -phase;
                    src2left = imagewidth - phase;
                } else if stay == 1 {
                    src2left = imagewidth - phase;
                } else {
                    src1left = -phase;
                }
            }
            _ => {
                if stay == 0 {
                    src1top = -phase;
                    src2top = imageheight - phase;
                } else if stay == 1 {
                    src2top = imageheight - phase;
                } else {
                    src1top = -phase;
                }
            }
        }
        let mut r1l = src1left;
        let mut r1r = src1left + imagewidth;
        let mut r1t = src1top;
        let mut r1b = src1top + imageheight;
        let mut r2l = src2left;
        let mut r2r = src2left + imagewidth;
        let mut r2t = src2top;
        let mut r2b = src2top + imageheight;
        if stay == 1 {
            if from == 0 || from == 2 {
                if r2r >= r1l && r2r < r1r {
                    r1l = r2r;
                }
                if r2l >= r1l && r2l < r1r {
                    r1r = r2l;
                }
            } else {
                if r2b >= r1t && r2b < r1b {
                    r1t = r2b;
                }
                if r2t >= r1t && r2t < r1b {
                    r1b = r2t;
                }
            }
        } else if stay == 2 {
            if from == 0 || from == 2 {
                if r1r >= r2l && r1r < r2r {
                    r2l = r1r;
                }
                if r1l >= r2l && r1l < r2r {
                    r2r = r1l;
                }
            } else {
                if r1b >= r2t && r1b < r2b {
                    r2t = r1b;
                }
                if r1t >= r2t && r1t < r2b {
                    r2b = r1t;
                }
            }
        }
        for ly in 0..sh {
            for lx in 0..sw {
                let lxi = lx as i64;
                let lyi = ly as i64;
                let in1 = lxi >= r1l && lxi < r1r && lyi >= r1t && lyi < r1b;
                let in2 = lxi >= r2l && lxi < r2r && lyi >= r2t && lyi < r2b;
                let p = if in2 && !in1 {
                    f.px2(lxi - src2left, lyi - src2top)
                } else if in1 {
                    f.px1(lxi - src1left, lyi - src1top)
                } else {
                    [0, 0, 0, 0]
                };
                let di = (ly * sw + lx) * 4;
                if di + 4 <= f.out.len() {
                    f.out[di..di + 4].copy_from_slice(&p);
                }
            }
        }
    }
}

pub struct ScrollProvider;

impl TransitionProvider for ScrollProvider {
    fn name(&self) -> &'static str {
        "scroll"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        check_sizes(req)?;
        let time = require_time(vm, req.options)?;
        let from = option_number(vm, req.options, "from").unwrap_or(0);
        let stay = option_number(vm, req.options, "stay").unwrap_or(0);
        let phase_max = if from == 0 || from == 2 {
            req.width.max(1)
        } else {
            req.height.max(1)
        };
        Ok(TransitionSetup {
            handler: Box::new(ScrollHandler { from, stay }),
            phase_max,
            time_ms: time,
            exchange: true,
        })
    }
}

pub fn core_transition_providers() -> Vec<Arc<dyn TransitionProvider>> {
    vec![
        Arc::new(CrossFadeProvider),
        Arc::new(UniversalProvider),
        Arc::new(ScrollProvider),
    ]
}
