//! Rule image snapshotting shared by `3duniversal` and `imagewipe`.

use krkr_core::classes::bitmap::BitmapState;
use krkr_core::classes::layer_core::LayerState;
use krkr_core::classes::layer_methods::read_image_storage;
use krkr_core::filesystem::storage::decode_image_bytes;
use krkr_core::main::plugin::{option_value, TransitionRequest};
use tjs2::{TjsThrow, Value, Vm};

use crate::transition_util::{pack4, START_FAILED};

#[derive(Clone)]
pub struct RuleImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl RuleImage {
    pub fn row(&self, y: i32) -> Option<&[u32]> {
        if y < 0 || y >= self.height || self.width <= 0 {
            return None;
        }
        let start = y as usize * self.width as usize;
        let end = start + self.width as usize;
        if end <= self.pixels.len() {
            Some(&self.pixels[start..end])
        } else {
            None
        }
    }

    fn from_rgba(width: i32, height: i32, rgba: &[u8]) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let n = width as usize * height as usize;
        if rgba.len() < n * 4 {
            return None;
        }
        let mut pixels = Vec::with_capacity(n);
        for i in 0..n {
            let o = i * 4;
            pixels.push(pack4(rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]));
        }
        Some(RuleImage {
            width,
            height,
            pixels,
        })
    }

    fn from_object(vm: &mut Vm, val: &Value) -> Option<Self> {
        let Value::Object(id) = val else {
            return None;
        };
        if let Ok(st) = vm.native_state::<LayerState>(*id) {
            let w = if st.image_width > 0 {
                st.image_width
            } else {
                st.width
            };
            let h = if st.image_height > 0 {
                st.image_height
            } else {
                st.height
            };
            if w > 0 && h > 0 {
                if let Some(img) = Self::from_rgba(w as i32, h as i32, &st.pixels) {
                    return Some(img);
                }
            }
        }
        if let Ok(bs) = vm.native_state::<BitmapState>(*id) {
            if let Some(img) =
                Self::from_rgba(bs.width as i32, bs.height as i32, &bs.pixels)
            {
                return Some(img);
            }
        }
        None
    }

    fn from_storage(vm: &mut Vm, name: &str, min_height: Option<i32>) -> Option<Self> {
        let data = read_image_storage(vm, name)?;
        let img = match krkr_core::main::host::host_handle(vm) {
            Some(h) => {
                let r = h.borrow().storage.decode_image_bytes(&data);
                r
            }
            None => decode_image_bytes(&data),
        }
        .ok()?;
        let mut rule = Self::from_rgba(img.width as i32, img.height as i32, &img.pixels)?;
        if let Some(min_h) = min_height {
            if min_h > rule.height && rule.height > 0 {
                let w = rule.width as usize;
                let old_h = rule.height as usize;
                let new_h = min_h as usize;
                let mut pixels = vec![0u32; w * new_h];
                for y in 0..new_h {
                    let src_y = y % old_h;
                    pixels[y * w..(y + 1) * w]
                        .copy_from_slice(&rule.pixels[src_y * w..(src_y + 1) * w]);
                }
                rule.pixels = pixels;
                rule.height = min_h;
            }
        }
        Some(rule)
    }

    /// Reads the mandatory `rule` option (object or image path), matching
    /// `CreateRuleProvider` in 3duniversal.cpp and the rule branch of
    /// imagewipe.cpp.
    fn load(
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
        min_height: Option<i32>,
    ) -> Result<Self, TjsThrow> {
        let rule = option_value(vm, req.options, "rule");
        match &rule {
            Value::Void | Value::Null => Err(TjsThrow::error(START_FAILED)),
            Value::Object(_) => {
                Self::from_object(vm, &rule).ok_or_else(|| TjsThrow::error(START_FAILED))
            }
            _ => {
                let name = tjs2::ops::to_string(&rule);
                Self::from_storage(vm, &name, min_height)
                    .ok_or_else(|| TjsThrow::error(START_FAILED))
            }
        }
    }

    pub fn from_options(
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<Self, TjsThrow> {
        Self::load(vm, req, None)
    }

    /// imagewipe loads string rules with `h = src1h` (desired height);
    /// the reference loader tiles rows when the image is shorter.
    pub fn from_options_with_min_height(
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
        min_height: i32,
    ) -> Result<Self, TjsThrow> {
        Self::load(vm, req, Some(min_height))
    }
}
