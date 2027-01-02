//! Shared wgpu runtime used by GPU renderers (DrawDeviceD3D backend, emote).
//!
//! Mirrors the presentation half of the reference `TVPCompositor` +
//! `iTVPRenderBackend`: one device/queue/surface per engine; plugins create
//! their own textures, pipelines and render into [`FrameTexture`]s, then call
//! [`WgpuHost::present_frame`] (visible window) or [`WgpuHost::read_frame`]
//! (offscreen capture).
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::sync::{Arc, Mutex, OnceLock};

use winit::window::Window;

const PRESENT_WGSL: &str = include_str!("present.wgsl");

fn gpu_log(msg: &str) {
    #[cfg(target_arch = "wasm32")]
    crate::util::log_line(msg);
    #[cfg(not(target_arch = "wasm32"))]
    eprintln!("{}", msg);
}

pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Order a later `LoadOp::Load` render pass after earlier colour-attachment
/// writes to the same texture.
///
/// wgpu's resource tracker keeps a texture in `COLOR_TARGET` between render
/// passes on the same target and emits no barrier for that transition. Tiled
/// mobile Vulkan drivers can then reload tiles from stale memory, which shows
/// up as blocky transparent/blank patches on reused attachments. Round-tripping
/// the texture through a sampled state before the loading pass forces explicit
/// colour-write -> attachment-read dependencies to be recorded.
pub fn sync_before_load_pass(encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
    encoder.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::RESOURCE,
        }),
    );
    encoder.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::COLOR_TARGET,
        }),
    );
}

#[derive(Clone)]
pub struct FrameTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    /// Unique id assigned when each frame texture is created, used to cache the present bind group.
    pub id: u64,
}

struct SurfaceState {
    surface: Option<wgpu::Surface<'static>>,
    config: Option<wgpu::SurfaceConfiguration>,
    /// Frame texture id and bind group used by the most recent present.
    present_bg: Option<(u64, wgpu::BindGroup)>,
}

pub struct WgpuHost {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_name: String,
    backend_name: String,
    present_layout: wgpu::BindGroupLayout,
    present_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    state: Mutex<SurfaceState>,
    window: Option<Arc<Window>>,
    /// Reusable GPU staging buffer for [`Self::read_frame`] (size, buffer).
    /// Reusing it avoids a fresh mapped allocation on every readback.
    readback: Mutex<Option<(u64, wgpu::Buffer)>>,
}

/// Pool of CPU frame buffers returned by [`recycle_frame_buffer`].
static FRAME_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Take a frame buffer of exactly `need` bytes from the reuse pool (or a
/// fresh allocation).
pub(crate) fn take_frame_buf(need: usize) -> Vec<u8> {
    let mut pool = FRAME_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = pool.iter().position(|b| b.len() == need) {
        return pool.swap_remove(pos);
    }
    if let Some(pos) = pool.iter().position(|b| b.capacity() >= need) {
        let mut b = pool.swap_remove(pos);
        b.clear();
        b.resize(need, 0);
        return b;
    }
    vec![0u8; need]
}

/// Return a consumed RGBA frame buffer (e.g. after uploading it to the host
/// UI) so the next readback can reuse its allocation.
pub fn recycle_frame_buffer(buf: Vec<u8>) {
    if buf.capacity() < (1 << 20) {
        return;
    }
    let mut pool = FRAME_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() < 4 {
        pool.push(buf);
    }
}

/// A frame readback in flight: a texture->buffer copy has been submitted and
/// an async map requested. The CPU pixels are collected later with
/// PendingReadback::finish, so GPU work overlaps the next tick / UI present.
#[cfg(not(target_arch = "wasm32"))]
pub struct PendingReadback {
    pub width: u32,
    pub height: u32,
    buffer: wgpu::Buffer,
    padded: usize,
    unpadded: usize,
    rx: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    started: std::time::Instant,
}

#[cfg(not(target_arch = "wasm32"))]
static PIPE_BUFFERS: Mutex<Vec<(u64, wgpu::Buffer)>> = Mutex::new(Vec::new());

/// Submit a texture->buffer copy + async map for a frame texture.
#[cfg(not(target_arch = "wasm32"))]
pub fn readback_start(host: &WgpuHost, frame: &FrameTexture) -> Option<PendingReadback> {
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 {
        return None;
    }
    let unpadded = (w * 4) as usize;
    let padded = (unpadded + 255) & !255;
    let need = (padded * h as usize) as u64;
    let buffer = {
        let mut pool = PIPE_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
        match pool.iter().position(|(cap, _)| *cap >= need) {
            Some(pos) => pool.swap_remove(pos).1,
            None => host.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("krkr-readback-pipe"),
                size: need.max(1),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
        }
    };
    let mut encoder = host
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("krkr-readback-pipe-encoder"),
        });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &frame.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    host.queue().submit(Some(encoder.finish()));
    let slice = buffer.slice(0..need);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    Some(PendingReadback {
        width: w,
        height: h,
        buffer,
        padded,
        unpadded,
        rx,
        started: std::time::Instant::now(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingReadback {
    /// Wait (usually already done) for the readback and copy the pixels out.
    pub fn finish(self, host: &WgpuHost) -> Option<(u32, u32, Vec<u8>)> {
        loop {
            let _ = host.device().poll(wgpu::PollType::Poll);
            match self.rx.try_recv() {
                Ok(Ok(())) => break,
                Ok(Err(_)) => return None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if self.started.elapsed() > std::time::Duration::from_secs(5) {
                        return None;
                    }
                    std::thread::yield_now();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
            }
        }
        let need = (self.padded * self.height as usize) as u64;
        let slice = self.buffer.slice(0..need);
        let data = slice.get_mapped_range();
        let total = self.unpadded * self.height as usize;
        let mut out = take_frame_buf(total);
        // Copy + alpha normalisation (every frame is opaque) in one pass.
        if self.unpadded == self.padded {
            for (d, s) in out.chunks_exact_mut(4).zip(data[..total].chunks_exact(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        } else {
            for y in 0..self.height as usize {
                let row = &data[y * self.padded..y * self.padded + self.unpadded];
                let dst = &mut out[y * self.unpadded..(y + 1) * self.unpadded];
                for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
            }
        }
        drop(data);
        self.buffer.unmap();
        {
            let mut pool = PIPE_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
            if pool.len() < 2 {
                pool.push((need, self.buffer.clone()));
            }
        }
        Some((self.width, self.height, out))
    }
}

fn choose_surface_format(caps: &wgpu::SurfaceCapabilities) -> Option<wgpu::TextureFormat> {
    const PREFERRED: [wgpu::TextureFormat; 4] = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ];
    for fmt in PREFERRED {
        if caps.formats.contains(&fmt) {
            return Some(fmt);
        }
    }
    caps.formats.first().copied()
}

impl WgpuHost {
    /// Synchronous constructor (native platforms).
    #[cfg(not(target_arch = "wasm32"))]
    fn new_inner(window: Option<Arc<Window>>, allow_surface: bool) -> Option<Self> {
        pollster::block_on(Self::new_inner_async(window, allow_surface))
    }

    /// Async constructor: the browser WebGPU API only exposes adapter/device
    /// requests as promises, so wasm awaits them instead of blocking.
    async fn new_inner_async(window: Option<Arc<Window>>, allow_surface: bool) -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        let _ = (&window, allow_surface);
        // Only the Windows fallback below reads WGPU_BACKEND.
        #[cfg_attr(not(windows), allow(unused_variables))]
        let env_backend = std::env::var("WGPU_BACKEND").is_ok();
        #[cfg(windows)]
        let desc = {
            let mut d = wgpu::InstanceDescriptor::from_env_or_default();
            if !env_backend {
                // On Windows the DX12 backend has a much smaller driver
                // footprint than Vulkan (~160MB less working set here).
                d.backends = wgpu::Backends::DX12;
            }
            d
        };
        #[cfg(not(windows))]
        let desc = wgpu::InstanceDescriptor::from_env_or_default();
        let instance = wgpu::Instance::new(&desc);
        #[cfg(target_arch = "wasm32")]
        let make_surface = |_inst: &wgpu::Instance| -> Option<wgpu::Surface<'static>> {
            // The web host presents RGBA frames itself; no winit surface.
            None
        };
        #[cfg(not(target_arch = "wasm32"))]
        let make_surface = |inst: &wgpu::Instance| -> Option<wgpu::Surface<'static>> {
            match (&window, allow_surface) {
                (Some(w), true) => match inst.create_surface(w.clone()) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        gpu_log(&format!("[wgpu] surface creation failed: {}", e));
                        None
                    }
                },
                _ => None,
            }
        };
        // Only the #[cfg(windows)] fallback below swaps the surface.
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut surface = make_surface(&instance);
        let mut adapter = instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: surface.as_ref(),
                force_fallback_adapter: false,
            },
        )
        .await
        .ok();
        if adapter.is_none() {
            adapter = instance.request_adapter(
                &wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: surface.as_ref(),
                    force_fallback_adapter: true,
                },
            )
            .await
            .ok();
        }
        #[cfg(windows)]
        if adapter.is_none() && !env_backend {
            let inst2 = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
            let surf2 = make_surface(&inst2);
            let mut ad = inst2.request_adapter(
                &wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: surf2.as_ref(),
                    force_fallback_adapter: false,
                },
            )
            .await
            .ok();
            if ad.is_none() {
                ad = inst2
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        compatible_surface: surf2.as_ref(),
                        force_fallback_adapter: true,
                    })
                    .await
                    .ok();
            }
            if ad.is_some() {
                // Surface keeps the instance alive internally.
                surface = surf2;
                adapter = ad;
            }
        }
        let adapter = match adapter {
            Some(a) => a,
            None => {
                gpu_log("[wgpu] no compatible adapter");
                return None;
            }
        };
        let info = adapter.get_info();
        let (device, queue) = match adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("krkr-wgpu"),
                // Use the MemoryUsage hint: D3D12 suballocation block sizes drop from 256MB/64MB to 8MB/4MB,
                // avoiding hundreds of MB of resident GPU heap for small textures/buffers.
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            })
            .await
        {
            Ok(d) => d,
            Err(e) => {
                gpu_log(&format!("[wgpu] device request failed: {}", e));
                return None;
            }
        };
        device.on_uncaptured_error(Arc::new(|err: wgpu::Error| {
            gpu_log(&format!("[wgpu] GPU error: {}", err));
        }));

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("krkr-present-shader"),
            source: wgpu::ShaderSource::Wgsl(PRESENT_WGSL.into()),
        });
        let present_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("krkr-present-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("krkr-present-pipeline-layout"),
            bind_group_layouts: &[&present_layout],
            push_constant_ranges: &[],
        });

        let mut config = None;
        if let (Some(surface), Some(win)) = (surface.as_ref(), window.as_ref()) {
            let caps = surface.get_capabilities(&adapter);
            let format = choose_surface_format(&caps).unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
            let size = win.inner_size();
            let want_mode = std::env::var("KRKR_RS_PRESENT_MODE")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let present_mode = match want_mode.as_str() {
                "immediate" | "now" | "off" => {
                    if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
                        wgpu::PresentMode::Immediate
                    } else if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                        wgpu::PresentMode::Mailbox
                    } else {
                        wgpu::PresentMode::AutoVsync
                    }
                }
                "mailbox" => {
                    if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                        wgpu::PresentMode::Mailbox
                    } else if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
                        wgpu::PresentMode::Immediate
                    } else {
                        wgpu::PresentMode::AutoVsync
                    }
                }
                _ => wgpu::PresentMode::AutoVsync,
            };
            if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                eprintln!("[wgpu] caps present_modes={:?} chosen={:?}", caps.present_modes, present_mode);
            }
            let cfg = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode,
                desired_maximum_frame_latency: 2,
                alpha_mode: caps
                    .alpha_modes
                    .first()
                    .copied()
                    .unwrap_or(wgpu::CompositeAlphaMode::Auto),
                view_formats: vec![],
            };
            surface.configure(&device, &cfg);
            config = Some(cfg);
        }
        let target_format = config
            .as_ref()
            .map(|c| c.format)
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
        let present_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("krkr-present-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("krkr-present-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            lod_min_clamp: 0.0,
            lod_max_clamp: 0.0,
            compare: None,
            anisotropy_clamp: 1,
            border_color: None,
        });
        crate::util::log_line(&format!(
            "kirilume: wgpu runtime: {} ({:?}, surface={})",
            info.name,
            info.backend,
            surface.is_some()
        ));
        Some(WgpuHost {
            device,
            queue,
            adapter_name: info.name,
            backend_name: format!("{:?}", info.backend),
            present_layout,
            present_pipeline,
            sampler,
            state: Mutex::new(SurfaceState {
                surface,
                config,
                present_bg: None,
            }),
            window,
            readback: Mutex::new(None),
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }
    pub fn has_surface(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .surface
            .is_some()
    }

    pub fn create_frame_texture(&self, width: u32, height: u32) -> FrameTexture {
        let width = width.max(1);
        let height = height.max(1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("krkr-frame"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FRAME_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        FrameTexture {
            texture,
            view,
            width,
            height,
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }

    /// Upload RGBA pixels (top-down) into a frame texture of the same size.
    pub fn upload_frame(&self, frame: &FrameTexture, width: u32, height: u32, pixels: &[u8]) {
        if frame.width != width || frame.height != height || width == 0 || height == 0 {
            return;
        }
        let need = (width as usize) * (height as usize) * 4;
        if pixels.len() < need {
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &frame.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels[..need],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Present a GPU frame to the OS window (letterboxed, bilinear scaled,
    /// same layout as the reference window texture compositor). No-op when
    /// the runtime has no surface (headless/offscreen harness).
    pub fn present_frame(&self, frame: &FrameTexture) {
        self.present_frame_with(frame, None);
    }

    /// Present with an optional already-recorded command buffer submitted in
    /// the same queue submission (saves one submit per frame on native).
    pub fn present_frame_with(&self, frame: &FrameTexture, pre: Option<wgpu::CommandBuffer>) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (frame, pre);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let Some(win) = &self.window else { return };
        let sz = win.inner_size();
        let (bw, bh) = (sz.width, sz.height);
        if bw == 0 || bh == 0 {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SurfaceState { surface, config, present_bg } = &mut *st;
        let Some(surface) = surface.as_ref() else {
            return;
        };
        if let Some(cfg) = config.as_mut() {
            if cfg.width != bw || cfg.height != bh {
                cfg.width = bw;
                cfg.height = bh;
                surface.configure(&self.device, cfg);
            }
        }
        let out = match surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                if let Some(cfg) = config.as_ref() {
                    surface.configure(&self.device, cfg);
                }
                match surface.get_current_texture() {
                    Ok(f) => f,
                    Err(_) => return,
                }
            }
            Err(_) => return,
        };
        // Reuse the present bind group while the frame texture is unchanged to avoid per-frame resource creation.
        let bind_group = match present_bg {
            Some((id, bg)) if *id == frame.id => bg.clone(),
            _ => {
                let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("krkr-present-bind"),
                    layout: &self.present_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&frame.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
                *present_bg = Some((frame.id, bg.clone()));
                bg
            }
        };
        let view = out
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let win_w = bw as f32;
        let win_h = bh as f32;
        let src_w = frame.width as f32;
        let src_h = frame.height as f32;
        let scale = (win_w / src_w).min(win_h / src_h);
        let dest_w = src_w * scale;
        let dest_h = src_h * scale;
        let dest_x = (win_w - dest_w) * 0.5;
        let dest_y = (win_h - dest_h) * 0.5;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("krkr-present-encoder"),
            });
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if dest_w > 0.0 && dest_h > 0.0 {
                let vp_w = dest_w.min(win_w);
                let vp_h = dest_h.min(win_h);
                let vp_x = dest_x.clamp(0.0, (win_w - vp_w).max(0.0));
                let vp_y = dest_y.clamp(0.0, (win_h - vp_h).max(0.0));
                rpass.set_viewport(vp_x, vp_y, vp_w, vp_h, 0.0, 1.0);
                rpass.set_pipeline(&self.present_pipeline);
                rpass.set_bind_group(0, &bind_group, &[]);
                rpass.draw(0..3, 0..1);
            }
        }
        let present_cb = encoder.finish();
        match pre {
            Some(pre_cb) => self.queue.submit([pre_cb, present_cb]),
            None => self.queue.submit([present_cb]),
        };
        drop(st);
        out.present();
        }
    }

    /// Copy a GPU frame back to CPU RGBA (top-down rows).
    /// Synchronous readback (native platforms).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_frame(&self, frame: &FrameTexture) -> Option<Vec<u8>> {
        pollster::block_on(self.read_frame_async(frame))
    }

    /// Async readback. On the web, `map_async` resolves through the browser
    /// event loop, so the caller must await it (the wasm host does).
    pub async fn read_frame_async(&self, frame: &FrameTexture) -> Option<Vec<u8>> {
        let w = frame.width;
        let h = frame.height;
        if w == 0 || h == 0 {
            return None;
        }
        let unpadded = (w * 4) as usize;
        let padded = (unpadded + 255) & !255;
        #[cfg(not(target_arch = "wasm32"))]
        let buffer = {
            let need = (padded * h as usize) as u64;
            let mut guard = self.readback.lock().unwrap_or_else(|e| e.into_inner());
            let reuse = matches!(guard.as_ref(), Some((cap, _)) if *cap >= need);
            if !reuse {
                let b = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("krkr-readback"),
                    size: need.max(1),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                *guard = Some((need.max(1), b));
            }
            guard.as_ref().map(|(_, b)| b.clone()).expect("readback buffer")
        };
        #[cfg(target_arch = "wasm32")]
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("krkr-readback"),
            size: (padded * h as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("krkr-readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &frame.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let started = std::time::Instant::now();
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            // Poll instead of the blocking wait: on Android the blocking
            // wait adds several milliseconds of latency before the callback
            // is observed.
            loop {
                let _ = self.device.poll(wgpu::PollType::Poll);
                match rx.try_recv() {
                    Ok(Ok(())) => break,
                    Ok(Err(_)) => return None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if started.elapsed() > std::time::Duration::from_secs(5) {
                            return None;
                        }
                        std::thread::yield_now();
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            use std::future::Future;
            use std::pin::Pin;
            use std::task::{Context, Poll, Waker};

            type MapState = (Option<Result<(), wgpu::BufferAsyncError>>, Option<Waker>);
            let shared: Arc<Mutex<MapState>> = Arc::new(Mutex::new((None, None)));
            {
                let shared = shared.clone();
                slice.map_async(wgpu::MapMode::Read, move |r| {
                    if let Ok(mut st) = shared.lock() {
                        st.0 = Some(r);
                        if let Some(waker) = st.1.take() {
                            waker.wake();
                        }
                    }
                });
            }
            struct MapWait(Arc<Mutex<MapState>>);
            impl Future for MapWait {
                type Output = Result<(), wgpu::BufferAsyncError>;
                fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                    let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(r) = st.0.take() {
                        return Poll::Ready(r);
                    }
                    st.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
            match MapWait(shared).await {
                Ok(()) => {}
                _ => return None,
            }
        }
        let data = slice.get_mapped_range();
        let total = unpadded * h as usize;
        let mut out = take_frame_buf(total);
        if unpadded == padded {
            out.copy_from_slice(&data[..total]);
        } else {
            for y in 0..h as usize {
                let row = &data[y * padded..y * padded + unpadded];
                out[y * unpadded..(y + 1) * unpadded].copy_from_slice(row);
            }
        }
        drop(data);
        buffer.unmap();
        Some(out)
    }
}

fn host_slot() -> &'static Mutex<Option<Arc<WgpuHost>>> {
    static HOST: OnceLock<Mutex<Option<Arc<WgpuHost>>>> = OnceLock::new();
    HOST.get_or_init(|| Mutex::new(None))
}

/// True unless the caller explicitly requested the software renderer.
pub fn gpu_requested() -> bool {
    !std::env::var("KRKR_RS_RENDER")
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "software" || v == "sw" || v == "0" || v == "off"
        })
        .unwrap_or(false)
}

/// Create (or lazily create headless) shared wgpu runtime.
pub fn ensure() -> Option<Arc<WgpuHost>> {
    if !gpu_requested() {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        // Never block on the web: only a host initialised via
        // init_global_async is returned.
        current()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut guard = host_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = guard.as_ref() {
            return Some(host.clone());
        }
        let host = Arc::new(WgpuHost::new_inner(None, false)?);
        *guard = Some(host.clone());
        Some(host)
    }
}

/// Initialize the shared runtime asynchronously (wasm/WebGPU): the browser
/// only resolves adapter/device requests as microtasks, so the web host
/// awaits this once before rendering.
#[cfg(target_arch = "wasm32")]
pub async fn init_global_async() -> Option<Arc<WgpuHost>> {
    if !gpu_requested() {
        return None;
    }
    if let Some(host) = current() {
        return Some(host);
    }
    let host = Arc::new(WgpuHost::new_inner_async(None, false).await?);
    *host_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(host.clone());
    Some(host)
}

/// Initialize/upgrade the shared runtime with a window surface when available.
#[cfg(not(target_arch = "wasm32"))]
pub fn init_window(window: Option<Arc<Window>>, allow_surface: bool) -> Option<Arc<WgpuHost>> {
    if !gpu_requested() {
        shutdown();
        return None;
    }
    let host = Arc::new(WgpuHost::new_inner(window, allow_surface)?);
    *host_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(host.clone());
    Some(host)
}

pub fn current() -> Option<Arc<WgpuHost>> {
    host_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn shutdown() {
    crate::render::wgpu_layers::reset_cache();
    let old = host_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(old);
}
