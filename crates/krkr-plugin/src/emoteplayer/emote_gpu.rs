//! GPU E-mote mesh renderer with CPU readback.
//!
//! Mirrors the reference emoteplayer GL path: icon textures are cached on
//! the GPU, meshes/masks are rasterised with wgpu pipelines matching
//! GLRenderBackend::applyEmoteBlend, and the finished target is read back
//! into the layer bitmap.

use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use emote::file::EmoteFile;
use emote::geometry::EmoteVertex;
use emote::runtime::{
    EmoteEngine, EmoteLimit, EmoteRenderHost, MASK_SLOT_COUNT, MASK_TARGET_BASE, TARGET_MAIN,
};
#[cfg(not(target_arch = "wasm32"))]
use emote::runtime::EmoteMaskPool;
use krkr_core::render::wgpu_ctx::{FrameTexture, WgpuHost, FRAME_FORMAT};

const SHADER_WGSL: &str = r#"
struct Globals {
    uniform_color: vec4<f32>,
    color_modulation: vec4<f32>,
    params: vec4<f32>,   // x=opacity, y=enable_color, z=enable_mask
    viewport: vec4<f32>, // zw=target pixel size
};
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> g: Globals;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>) -> VsOut {
    var o: VsOut;
    o.pos = vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    return o;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Sample both textures before branching (WebGPU uniform control flow).
    var c = textureSample(tex, samp, in.uv);
    let muv = in.pos.xy / g.viewport.zw;
    let mc = textureSample(mask_tex, samp, muv);
    if (g.params.z > 0.5) {
        if (mc.a < 0.5) {
            discard;
        }
    }
    if (g.params.y > 0.5) {
        c = vec4<f32>(
            g.uniform_color.r,
            g.uniform_color.g,
            g.uniform_color.b,
            g.uniform_color.a * c.a
        );
    }
    c = c * g.color_modulation;
    c = vec4<f32>(c.r, c.g, c.b, c.a * g.params.x);
    return c;
}
"#;

const ATTRS: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum TargetKey {
    Out,
    Mask(usize),
}

struct GpuDraw {
    target: TargetKey,
    blend: usize,
    texture: wgpu::TextureView,
    mask: Option<wgpu::TextureView>,
    first_index: u32,
    index_count: u32,
    opacity: f32,
    uniform_color: Option<[f32; 4]>,
    color_modulation: [f32; 4],
    target_size: (u32, u32),
}

enum Op {
    Clear(TargetKey),
    Draw(GpuDraw),
}

struct EmoteGpuPipelines {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    mesh: Vec<wgpu::RenderPipeline>,
}

struct GpuImage {
    width: u32,
    height: u32,
    #[allow(dead_code)]
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct ReadbackBuffer {
    width: u32,
    height: u32,
    padded: u32,
    buffer: wgpu::Buffer,
}

struct EmoteGpuState {
    host_key: usize,
    pipelines: Option<EmoteGpuPipelines>,
    frame: Option<FrameTexture>,
    layer_frames: HashMap<u64, (FrameTexture, u64)>,
    masks: HashMap<usize, GpuImage>,
    icons: HashMap<(u64, usize, usize), (GpuImage, u64)>,
    blank: Option<GpuImage>,
    readback: Option<ReadbackBuffer>,
    frame_no: u64,
}

impl Default for EmoteGpuState {
    fn default() -> Self {
        EmoteGpuState {
            host_key: 0,
            pipelines: None,
            frame: None,
            layer_frames: HashMap::new(),
            masks: HashMap::new(),
            icons: HashMap::new(),
            blank: None,
            readback: None,
            frame_no: 0,
        }
    }
}

static EMOTE_GPU_STATE: OnceLock<Mutex<EmoteGpuState>> = OnceLock::new();

fn state() -> &'static Mutex<EmoteGpuState> {
    EMOTE_GPU_STATE.get_or_init(|| Mutex::new(EmoteGpuState::default()))
}

impl EmoteGpuState {
    fn ensure(&mut self, host: &WgpuHost) -> bool {
        let key = host as *const WgpuHost as usize;
        if self.pipelines.is_some() && self.host_key == key {
            return true;
        }
        self.host_key = key;
        self.pipelines = Some(create_pipelines(host.device()));
        self.frame = None;
        self.layer_frames.clear();
        self.masks.clear();
        self.icons.clear();
        self.blank = Some(create_image(
            host,
            1,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING,
            Some(&[255u8, 255, 255, 255]),
        ));
        self.readback = None;
        self.frame_no = 0;
        true
    }

    fn prune(&mut self) {
        const MAX_ICONS: usize = 768;
        const MAX_AGE: u64 = 600;
        let now = self.frame_no;
        self.layer_frames
            .retain(|_, (_, used)| now.saturating_sub(*used) < MAX_AGE);
        self.icons
            .retain(|_, (_, used)| now.saturating_sub(*used) < MAX_AGE);
        if self.icons.len() > MAX_ICONS {
            let mut ages: Vec<u64> = self.icons.values().map(|(_, used)| *used).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() - MAX_ICONS];
            self.icons.retain(|_, (_, used)| *used >= cutoff);
        }
    }
}

fn create_pipelines(device: &wgpu::Device) -> EmoteGpuPipelines {
    use wgpu::BlendFactor as F;
    use wgpu::BlendOperation as O;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("krkr-emote-gpu-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("krkr-emote-gpu-layout"),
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
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("krkr-emote-gpu-pipeline-layout"),
        bind_group_layouts: &[&layout],
        push_constant_ranges: &[],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("krkr-emote-gpu-sampler"),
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
    let make = |blend: wgpu::BlendState| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("krkr-emote-gpu-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 16,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ATTRS,
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FRAME_FORMAT,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        })
    };
    let blend_component = |src: F, dst: F, op: O| wgpu::BlendComponent {
        src_factor: src,
        dst_factor: dst,
        operation: op,
    };
    // 0: normal (modes 0/3/default): color over, alpha max.
    let normal = wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
        alpha: blend_component(F::One, F::One, O::Max),
    };
    // 1: multiply (modes 1/4): dst * src.
    let multiply = wgpu::BlendState {
        color: blend_component(F::Dst, F::One, O::Add),
        alpha: blend_component(F::Zero, F::One, O::Add),
    };
    // 2: uniform color (mode 21): straight alpha blend for both channels.
    let uniform = wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
        alpha: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
    };
    // 3: additive/light (modes 17/20).
    let add = wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::One, O::Add),
        alpha: blend_component(F::One, F::One, O::Add),
    };
    let mesh = vec![make(normal), make(multiply), make(uniform), make(add)];
    EmoteGpuPipelines {
        layout,
        sampler,
        mesh,
    }
}

fn create_image(
    host: &WgpuHost,
    width: u32,
    height: u32,
    usage: wgpu::TextureUsages,
    pixels: Option<&[u8]>,
) -> GpuImage {
    let width = width.max(1);
    let height = height.max(1);
    let texture = host.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("krkr-emote-gpu-image"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FRAME_FORMAT,
        usage: usage | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    if let Some(px) = pixels {
        let need = (width as usize) * (height as usize) * 4;
        if px.len() >= need {
            host.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &px[..need],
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
    }
    GpuImage {
        width,
        height,
        texture,
        view,
    }
}

fn ensure_mask(
    host: &WgpuHost,
    st: &mut EmoteGpuState,
    slot: usize,
    width: u32,
    height: u32,
) {
    let needs_new = match st.masks.get(&slot) {
        Some(m) => m.width != width.max(1) || m.height != height.max(1),
        None => true,
    };
    if needs_new {
        let img = create_image(
            host,
            width,
            height,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            None,
        );
        st.masks.insert(slot, img);
    }
}

fn ensure_frame(host: &WgpuHost, st: &mut EmoteGpuState, width: u32, height: u32) {
    let needs_new = match st.frame.as_ref() {
        Some(f) => f.width != width.max(1) || f.height != height.max(1),
        None => true,
    };
    if needs_new {
        st.frame = Some(host.create_frame_texture(width.max(1), height.max(1)));
    }
}

fn mesh_pipeline_index(mode: i32) -> usize {
    match mode {
        1 | 4 => 1,
        21 => 2,
        17 | 20 => 3,
        _ => 0,
    }
}

struct GpuEmoteHost<'a> {
    host: &'a WgpuHost,
    st: &'a mut EmoteGpuState,
    ops: &'a mut Vec<Op>,
    verts: &'a mut Vec<[f32; 4]>,
    indices: &'a mut Vec<u32>,
    width: u32,
    height: u32,
    icon_views: Vec<(wgpu::TextureView, u32, u32)>,
    cur_target: TargetKey,
    mask_slot: Option<usize>,
    blend_mode: i32,
    uniform_color: Option<[f32; 4]>,
}

impl<'a> EmoteRenderHost for GpuEmoteHost<'a> {
    fn icon_texture(
        &mut self,
        file: &EmoteFile,
        source_idx: usize,
        icon_idx: usize,
    ) -> Option<usize> {
        let key = (file.uid(), source_idx, icon_idx);
        let now = self.st.frame_no;
        if !self.st.icons.contains_key(&key) {
            let (iw, ih, rgba) = file.icon_rgba(source_idx, icon_idx)?;
            if iw <= 0 || ih <= 0 {
                return None;
            }
            let img = create_image(
                self.host,
                iw as u32,
                ih as u32,
                wgpu::TextureUsages::TEXTURE_BINDING,
                Some(&rgba),
            );
            self.st.icons.insert(key, (img, now));
        }
        let (img, used) = self.st.icons.get_mut(&key)?;
        *used = now;
        let entry = (img.view.clone(), img.width, img.height);
        self.icon_views.push(entry);
        Some(self.icon_views.len() - 1)
    }

    fn set_target(&mut self, target: usize) {
        if target == TARGET_MAIN {
            self.cur_target = TargetKey::Out;
        } else if let Some(slot) = target.checked_sub(MASK_TARGET_BASE) {
            if slot < MASK_SLOT_COUNT {
                ensure_mask(self.host, self.st, slot, self.width, self.height);
                self.cur_target = TargetKey::Mask(slot);
            }
        }
    }

    fn set_mask(&mut self, mask: Option<usize>) {
        self.mask_slot = mask.and_then(|t| t.checked_sub(MASK_TARGET_BASE));
    }

    fn set_blend(
        &mut self,
        blend_mode: i32,
        _opacity: f32,
        uniform_color: Option<[f32; 4]>,
        _color_modulation: [f32; 4],
    ) {
        self.blend_mode = blend_mode;
        self.uniform_color = uniform_color;
    }

    fn draw_mesh(
        &mut self,
        vertices: &[EmoteVertex],
        indices: &[u16],
        texture: usize,
        opacity: f32,
        color_modulation: [f32; 4],
    ) {
        if self.blend_mode == 6 || self.width == 0 || self.height == 0 {
            return;
        }
        if vertices.is_empty() || indices.len() < 3 {
            return;
        }
        let Some((view, _tw, _th)) = self.icon_views.get(texture).cloned() else {
            return;
        };
        let mask = self.mask_slot.and_then(|slot| {
            self.st.masks.get(&slot).map(|m| m.view.clone())
        });
        let base = self.verts.len() as u32;
        for v in vertices {
            // Runtime vertices use y=+1 at the bottom; wgpu NDC y=+1 is top.
            self.verts.push([v.x, -v.y, v.u, v.v]);
        }
        let first_index = self.indices.len() as u32;
        for &idx in indices {
            self.indices.push(base + idx as u32);
        }
        let uniform_color = if self.blend_mode == 21 {
            self.uniform_color
        } else {
            None
        };
        self.ops.push(Op::Draw(GpuDraw {
            target: self.cur_target,
            blend: mesh_pipeline_index(self.blend_mode),
            texture: view,
            mask,
            first_index,
            index_count: indices.len() as u32,
            opacity,
            uniform_color,
            color_modulation,
            target_size: (self.width, self.height),
        }));
    }

    fn clear_target(&mut self, target: usize) {
        if target == TARGET_MAIN {
            self.ops.push(Op::Clear(TargetKey::Out));
        } else if let Some(slot) = target.checked_sub(MASK_TARGET_BASE) {
            if slot < MASK_SLOT_COUNT {
                ensure_mask(self.host, self.st, slot, self.width, self.height);
                self.ops.push(Op::Clear(TargetKey::Mask(slot)));
            }
        }
    }

    fn log(&mut self, message: &str) {
        eprintln!("[emote-gpu] {}", message);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn readback_into(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &FrameTexture,
    rb: &mut Option<ReadbackBuffer>,
    out: &mut [u8],
) -> bool {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 {
        return false;
    }
    let unpadded = (w * 4) as usize;
    let padded = ((unpadded + 255) & !255) as u32;
    let need = padded as usize * h as usize;
    let recreate = match rb.as_ref() {
        Some(r) => r.width != w || r.height != h || r.padded != padded,
        None => true,
    };
    if recreate {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("krkr-emote-gpu-readback"),
            size: need as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        *rb = Some(ReadbackBuffer {
            width: w,
            height: h,
            padded,
            buffer,
        });
    }
    let Some(r) = rb.as_ref() else {
        return false;
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("krkr-emote-gpu-readback-encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &frame.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &r.buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let slice = r.buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    if !matches!(rx.recv(), Ok(Ok(()))) {
        return false;
    }
    {
        let data = slice.get_mapped_range();
        let row_bytes = unpadded;
        let padded_usize = padded as usize;
        for y in 0..h as usize {
            let src = y * padded_usize;
            let dst = y * row_bytes;
            if src + row_bytes <= data.len() && dst + row_bytes <= out.len() {
                out[dst..dst + row_bytes].copy_from_slice(&data[src..src + row_bytes]);
            }
        }
    }
    r.buffer.unmap();
    true
}

#[cfg(not(target_arch = "wasm32"))]
fn execute_ops(
    host: &WgpuHost,
    st: &mut EmoteGpuState,
    ops: &[Op],
    verts: &[[f32; 4]],
    indices: &[u32],
    clear_output: bool,
    target: Option<&FrameTexture>,
    canvas: &mut [u8],
) -> bool {
    let Some(frame) = target.cloned().or_else(|| st.frame.clone()) else {
        return false;
    };
    let mut rb = st.readback.take();
    let ok = {
        let Some(pipelines) = st.pipelines.as_ref() else {
            st.readback = rb;
            return false;
        };
        let Some(blank_img) = st.blank.as_ref() else {
            st.readback = rb;
            return false;
        };
        let blank = blank_img.view.clone();
        let mut mask_views: HashMap<usize, wgpu::TextureView> = HashMap::new();
        for (slot, img) in st.masks.iter() {
            mask_views.insert(*slot, img.view.clone());
        }
        let device = host.device();
        let queue = host.queue();

        let mut vbuf = None;
        let mut ibuf = None;
        if !verts.is_empty() && !indices.is_empty() {
            let mut vb_bytes = Vec::with_capacity(verts.len() * 16);
            for v in verts {
                for f in v {
                    vb_bytes.extend_from_slice(&f.to_ne_bytes());
                }
            }
            let mut ib_bytes = Vec::with_capacity(indices.len() * 4);
            for idx in indices {
                ib_bytes.extend_from_slice(&idx.to_ne_bytes());
            }
            let vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("krkr-emote-gpu-vb"),
                size: vb_bytes.len() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&vb, 0, &vb_bytes);
            let ib = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("krkr-emote-gpu-ib"),
                size: ib_bytes.len() as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&ib, 0, &ib_bytes);
            vbuf = Some(vb);
            ibuf = Some(ib);
        }

        struct Prepared {
            bind_group: wgpu::BindGroup,
            _ubuf: wgpu::Buffer,
        }
        let mut prepared: Vec<Option<Prepared>> = Vec::with_capacity(ops.len());
        for op in ops {
            match op {
                Op::Clear(_) => prepared.push(None),
                Op::Draw(d) => {
                    let enable_color = if d.uniform_color.is_some() { 1.0f32 } else { 0.0 };
                    let enable_mask = if d.mask.is_some() { 1.0f32 } else { 0.0 };
                    let mut ub = [0u8; 64];
                    let uc = d.uniform_color.unwrap_or([0.0; 4]);
                    let mut write_f = |i: usize, v: f32| {
                        ub[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
                    };
                    write_f(0, uc[0]);
                    write_f(1, uc[1]);
                    write_f(2, uc[2]);
                    write_f(3, uc[3]);
                    for k in 0..4 {
                        write_f(4 + k, d.color_modulation[k]);
                    }
                    write_f(8, d.opacity);
                    write_f(9, enable_color);
                    write_f(10, enable_mask);
                    write_f(14, d.target_size.0 as f32);
                    write_f(15, d.target_size.1 as f32);
                    let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("krkr-emote-gpu-ub"),
                        size: 64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    queue.write_buffer(&ubuf, 0, &ub);
                    let mask_view = d.mask.as_ref().unwrap_or(&blank);
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("krkr-emote-gpu-bg"),
                        layout: &pipelines.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&d.texture),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&pipelines.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: ubuf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(mask_view),
                            },
                        ],
                    });
                    prepared.push(Some(Prepared {
                        bind_group: bg,
                        _ubuf: ubuf,
                    }));
                }
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("krkr-emote-gpu-encoder"),
        });
        let mut pending_clear: HashMap<TargetKey, bool> = HashMap::new();
        if clear_output {
            pending_clear.insert(TargetKey::Out, true);
        }
        let mut i = 0usize;
        while i < ops.len() {
            while i < ops.len() {
                if let Op::Clear(t) = &ops[i] {
                    pending_clear.insert(*t, true);
                    i += 1;
                } else {
                    break;
                }
            }
            if i >= ops.len() {
                break;
            }
            let target = match &ops[i] {
                Op::Draw(d) => d.target,
                Op::Clear(_) => continue,
            };
            let start = i;
            while i < ops.len() {
                match &ops[i] {
                    Op::Draw(d) if d.target == target => i += 1,
                    _ => break,
                }
            }
            let end = i;
            let target_texture = match target {
                TargetKey::Out => Some(&frame.texture),
                TargetKey::Mask(slot) => st.masks.get(&slot).map(|m| &m.texture),
            };
            let (view, _vw, _vh) = match target {
                TargetKey::Out => (frame.view.clone(), frame.width, frame.height),
                TargetKey::Mask(slot) => match mask_views.get(&slot) {
                    Some(v) => (v.clone(), frame.width, frame.height),
                    None => continue,
                },
            };
            let load = if pending_clear.remove(&target).unwrap_or(false) {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            } else {
                if let Some(tex) = target_texture {
                    krkr_core::render::wgpu_ctx::sync_before_load_pass(&mut encoder, tex);
                }
                wgpu::LoadOp::Load
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("krkr-emote-gpu-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                if let (Some(vb), Some(ib)) = (vbuf.as_ref(), ibuf.as_ref()) {
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                }
                for k in start..end {
                    let Op::Draw(d) = &ops[k] else { continue };
                    let Some(p) = prepared[k].as_ref() else { continue };
                    let Some(pipe) = pipelines.mesh.get(d.blend) else {
                        continue;
                    };
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(0, &p.bind_group, &[]);
                    pass.draw_indexed(
                        d.first_index..d.first_index + d.index_count,
                        0,
                        0..1,
                    );
                }
            }
        }
        if pending_clear.remove(&TargetKey::Out).unwrap_or(false) {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-emote-gpu-clear-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        queue.submit(Some(encoder.finish()));
        if target.is_some() {
            true
        } else {
            readback_into(device, queue, &frame, &mut rb, canvas)
        }
    };
    st.readback = rb;
    ok
}

/// Render the engine's current pose with GPU meshes and copy the final RGBA
/// frame back into canvas (top-down, width * height * 4 bytes).
pub(crate) fn render_emote_to_canvas(
    engine: &mut EmoteEngine,
    limit: EmoteLimit,
    width: u32,
    height: u32,
    clear: bool,
    canvas: &mut Vec<u8>,
) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (engine, limit, width, height, clear, canvas);
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if width == 0 || height == 0 || !krkr_core::render::wgpu_ctx::gpu_requested() {
            return false;
        }
        let Some(host) = krkr_core::render::wgpu_ctx::ensure() else {
            return false;
        };
        {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if std::env::var("KRKR_RS_DEBUG_EMOTE").is_ok()
                && !LOGGED.swap(true, Ordering::Relaxed)
            {
                eprintln!("[emote-gpu] using wgpu renderer {}x{}", width, height);
            }
        }
        let need = (width as usize) * (height as usize) * 4;
        if canvas.len() != need {
            canvas.clear();
            canvas.resize(need, 0);
        }
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *guard;
        if !st.ensure(&host) {
            return false;
        }
        st.frame_no = st.frame_no.wrapping_add(1);
        if st.frame_no % 120 == 0 {
            st.prune();
        }
        ensure_frame(&host, st, width, height);
        if !clear {
            let Some(frame) = st.frame.as_ref() else {
                return false;
            };
            host.upload_frame(frame, width, height, canvas);
        }
        let mut verts: Vec<[f32; 4]> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut ops: Vec<Op> = Vec::new();
        {
            let mut ehost = GpuEmoteHost {
                host: &host,
                st,
                ops: &mut ops,
                verts: &mut verts,
                indices: &mut indices,
                width,
                height,
                icon_views: Vec::new(),
                cur_target: TargetKey::Out,
                mask_slot: None,
                blend_mode: 0,
                uniform_color: None,
            };
            let mut pool = EmoteMaskPool::default();
            engine.draw(&mut ehost, TARGET_MAIN, limit, &mut pool);
        }
        execute_ops(&host, st, &ops, &verts, &indices, clear, None, canvas)
    }
}

/// Render the engine pose directly into a per-layer GPU texture and publish
/// it to the layer compositor. Avoids GPU readback + CPU copy + re-upload.
pub(crate) fn render_emote_to_layer_frame(
    engine: &mut EmoteEngine,
    limit: EmoteLimit,
    width: u32,
    height: u32,
    clear: bool,
    layer: tjs2::ObjId,
    version: u64,
) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (engine, limit, width, height, clear, layer, version);
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if width == 0 || height == 0 || !krkr_core::render::wgpu_ctx::gpu_requested() {
            return false;
        }
        let Some(host) = krkr_core::render::wgpu_ctx::ensure() else {
            return false;
        };
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *guard;
        if !st.ensure(&host) {
            return false;
        }
        st.frame_no = st.frame_no.wrapping_add(1);
        if st.frame_no % 120 == 0 {
            st.prune();
        }
        let key = (layer.index() as u64) | ((layer.generation() as u64) << 32);
        let frame = match st.layer_frames.get(&key) {
            Some((f, _)) if f.width == width && f.height == height => {
                let f = f.clone();
                if let Some((_, used)) = st.layer_frames.get_mut(&key) {
                    *used = st.frame_no;
                }
                f
            }
            _ => {
                let f = host.create_frame_texture(width, height);
                st.layer_frames.insert(key, (f.clone(), st.frame_no));
                f
            }
        };
        let mut verts: Vec<[f32; 4]> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut ops: Vec<Op> = Vec::new();
        {
            let mut ehost = GpuEmoteHost {
                host: &host,
                st,
                ops: &mut ops,
                verts: &mut verts,
                indices: &mut indices,
                width,
                height,
                icon_views: Vec::new(),
                cur_target: TargetKey::Out,
                mask_slot: None,
                blend_mode: 0,
                uniform_color: None,
            };
            let mut pool = EmoteMaskPool::default();
            engine.draw(&mut ehost, TARGET_MAIN, limit, &mut pool);
        }
        let ok = execute_ops(
            &host,
            st,
            &ops,
            &verts,
            &indices,
            clear,
            Some(&frame),
            &mut [],
        );
        if ok {
            krkr_core::render::wgpu_layers::publish_layer_frame(layer, frame, version);
        }
        ok
    }
}

/// Drop cached icon textures belonging to an unloaded EmoteFile.
pub(crate) fn forget_file(uid: u64) {
    if let Some(m) = EMOTE_GPU_STATE.get() {
        let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
        st.icons.retain(|(file_uid, _, _), _| *file_uid != uid);
    }
}

