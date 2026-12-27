//! GPU frame presentation (`TVPCompositor` equivalent).
//!
//! Layer composition stays on the CPU at the game's design resolution (as in
//! the reference engine's software layer path); the resulting frame is
//! uploaded to a texture on the shared [`WgpuHost`] and presented with the
//! same letterboxing/bilinear path used by GPU-rendered draw devices, so the
//! process keeps a single wgpu device and surface per window.

use std::sync::Arc;

use crate::render::wgpu_ctx::{FrameTexture, WgpuHost};

pub struct GpuPresenter {
    host: Arc<WgpuHost>,
    frame: Option<FrameTexture>,
}

impl GpuPresenter {
    pub fn new(host: Arc<WgpuHost>) -> Option<Self> {
        if !host.has_surface() {
            return None;
        }
        Some(GpuPresenter { host, frame: None })
    }

    pub fn present(&mut self, src_w: u32, src_h: u32, pixels: &[u8]) {
        if src_w == 0 || src_h == 0 {
            return;
        }
        let needed = (src_w as usize)
            .saturating_mul(src_h as usize)
            .saturating_mul(4);
        if pixels.len() < needed {
            return;
        }
        let needs_new = match &self.frame {
            Some(f) => f.width != src_w || f.height != src_h,
            None => true,
        };
        if needs_new {
            self.frame = Some(self.host.create_frame_texture(src_w, src_h));
        }
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        self.host.upload_frame(frame, src_w, src_h, &pixels[..needed]);
        self.host.present_frame(frame);
    }
}
