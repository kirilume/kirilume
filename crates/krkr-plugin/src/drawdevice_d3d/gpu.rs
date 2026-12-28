//! wgpu-backed renderer for DrawDeviceD3D.
//!
//! Mirrors the reference `DrawDeviceD3D` + `iTVPRenderBackend` GPU path: D3D
//! layer pictures, LayerManager pages and D3DEmotePlayer meshes are drawn with
//! wgpu pipelines into a frame texture, then presented/captured by the shared
//! `WgpuHost`. The software CPU compositor in `drawdevice_d3d/mod.rs` is kept as
//! the fallback (`KRKR_RS_RENDER=software` or when wgpu is unavailable).

use std::collections::HashMap;

use krkr_core::classes::layer_core::{composite_root_layer_rgba, window_root_layers};
use krkr_core::classes::video::VideoOverlayState;
use krkr_core::main::host::host_handle;
use krkr_core::render::wgpu_ctx::{FrameTexture, WgpuHost, FRAME_FORMAT};
use emote::file::EmoteFile;
use emote::geometry::EmoteVertex;
use emote::math::{emote_translate, Matrix4};
use emote::runtime::{
    EmoteMaskPool, EmoteRenderHost, MASK_SLOT_COUNT, MASK_TARGET_BASE, TARGET_MAIN,
};
use tjs2::{ObjId, TjsThrow, Vm};

use super::{
    collect_draw_layers, d3d_picture_quad, drive_layers_on_update, D3DDeviceState,
    D3DEmotePlayerState, D3DImageState, D3DLayerState, D3DPictureState,
};

const SHADER_WGSL: &str = r#"
struct Globals {
    uniform_color: vec4<f32>,
    color_modulation: vec4<f32>,
    params: vec4<f32>,   // x=opacity, y=enable_color, z=enable_mask, w=method (-1 emote, 100+rm)
    viewport: vec4<f32>, // xy=target pixel size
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
    let method = i32(g.params.w);
    if (method >= 100) {
        var c = textureSample(tex, samp, in.uv);
        let m = method - 100;
        let opa = g.params.x;
        if (m == 7) {
            c = g.uniform_color;
        } else if (m == 2) {
            let na = floor(opa * 255.0 * (255.0 / 256.0)) / 255.0;
            c = vec4<f32>(c.r, c.g, c.b, na);
        } else if (m == 1) {
            let na = floor(c.a * opa * 255.0 * (255.0 / 256.0)) / 255.0;
            c = vec4<f32>(c.r, c.g, c.b, na);
        } else if (m == 3) {
            let k = opa * (255.0 / 256.0);
            c = vec4<f32>(c.r * k, c.g * k, c.b * k, 0.0);
        } else if (m == 4 || m == 5 || m == 6) {
            let k = opa * (255.0 / 256.0);
            c = vec4<f32>(
                1.0 - (1.0 - c.r) * k,
                1.0 - (1.0 - c.g) * k,
                1.0 - (1.0 - c.b) * k,
                c.a
            );
        } else if (m == 9) {
            c = vec4<f32>(c.r, c.g, c.b, 1.0);
        }
        return c;
    }
    var c = textureSample(tex, samp, in.uv);
    if (g.params.z > 0.5) {
        let muv = in.pos.xy / g.viewport.zw;
        let mc = textureSample(mask_tex, samp, muv);
        c = vec4<f32>(c.r, c.g, c.b, c.a * mc.a);
    }
    if (g.params.y > 0.5) {
        c = vec4<f32>(g.uniform_color.r, g.uniform_color.g, g.uniform_color.b, g.uniform_color.a * c.a);
    }
    c = c * g.color_modulation;
    c = vec4<f32>(c.r, c.g, c.b, c.a * g.params.x);
    return c;
}
"#;

pub(super) fn gpu_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("KRKR_RS_RENDER") {
        Ok(v) => {
            let s = v.trim().to_ascii_lowercase();
            !(s == "software" || s == "sw" || s == "cpu" || s == "0")
        }
        Err(_) => true,
    })
}

/// RM layer-pipeline method codes (matches reference vk2d_layer.frag).
#[allow(dead_code)]
const RM_COPY: i32 = 100;
const RM_ALPHA: i32 = 101;
const RM_CONSTALPHA: i32 = 102;
const RM_ADD: i32 = 103;
const RM_SUB: i32 = 104;
const RM_MUL: i32 = 105;
const RM_MUL_HDA: i32 = 106;
#[allow(dead_code)]
const RM_FILL: i32 = 107;
const RM_COPYCOLOR: i32 = 108;
const RM_COPYOPAQUE: i32 = 109;
const RM_COPYMASK: i32 = 110;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum TargetKey {
    Out,
    Prev,
    Mask(usize),
}

#[derive(Clone, Copy)]
enum BlendKind {
    Mesh(usize),
    Rm(usize),
}

struct GpuDraw {
    target: TargetKey,
    blend: BlendKind,
    texture: wgpu::TextureView,
    mask: Option<wgpu::TextureView>,
    vertices: Vec<[f32; 4]>,
    indices: Vec<u16>,
    opacity: f32,
    uniform_color: Option<[f32; 4]>,
    color_modulation: [f32; 4],
    method: f32,
    target_size: (u32, u32),
}

struct GpuBatch {
    draws: Vec<GpuDraw>,
    draw_seq: Vec<u32>,
    /// Clear operations keyed by (target, generation). A new generation starts
    /// a new render pass with `LoadOp::Clear` at the point the clear was issued.
    clears: HashMap<(TargetKey, u32), [f64; 4]>,
    clear_seq: HashMap<TargetKey, u32>,
}

impl GpuBatch {
    fn new() -> Self {
        GpuBatch {
            draws: Vec::new(),
            draw_seq: Vec::new(),
            clears: HashMap::new(),
            clear_seq: HashMap::new(),
        }
    }
    fn clear(&mut self, key: TargetKey, color: [f64; 4]) {
        let seq = self.clear_seq.get(&key).copied().unwrap_or(0) + 1;
        self.clear_seq.insert(key, seq);
        self.clears.insert((key, seq), color);
    }
    fn push(&mut self, draw: GpuDraw) {
        let seq = self.clear_seq.get(&draw.target).copied().unwrap_or(0);
        self.draw_seq.push(seq);
        self.draws.push(draw);
    }
}

struct GpuPipelines {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    mesh: Vec<wgpu::RenderPipeline>,
    rm: Vec<wgpu::RenderPipeline>,
}

struct GpuImage {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

pub(super) struct GpuDeviceState {
    host_key: usize,
    pipelines: Option<GpuPipelines>,
    frame: Option<FrameTexture>,
    prev: Option<FrameTexture>,
    masks: HashMap<usize, GpuImage>,
    icons: HashMap<(u64, usize, usize), (GpuImage, u64)>,
    d3d_images: HashMap<ObjId, (u64, GpuImage, u64)>,
    video_overlays: HashMap<ObjId, (u64, GpuImage, u64)>,
    managers: HashMap<i64, GpuImage>,
    blank: Option<GpuImage>,
    frame_no: u64,
}

impl Default for GpuDeviceState {
    fn default() -> Self {
        GpuDeviceState {
            host_key: 0,
            pipelines: None,
            frame: None,
            prev: None,
            masks: HashMap::new(),
            icons: HashMap::new(),
            d3d_images: HashMap::new(),
            video_overlays: HashMap::new(),
            managers: HashMap::new(),
            blank: None,
            frame_no: 0,
        }
    }
}

impl GpuDeviceState {
    fn ensure(&mut self, host: &WgpuHost) {
        let key = host as *const WgpuHost as usize;
        if self.pipelines.is_some() && self.host_key == key {
            return;
        }
        self.host_key = key;
        self.pipelines = Some(create_pipelines(host.device()));
        self.frame = None;
        self.prev = None;
        self.masks.clear();
        self.icons.clear();
        self.d3d_images.clear();
        self.video_overlays.clear();
        self.managers.clear();
        self.blank = None;
        self.frame_no = 0;
    }

    /// Drop stale cached textures so long-running sessions do not grow without
    /// bound (D3DImage objects removed by scripts, E-mote icon atlases of
    /// inactive characters, etc.).
    fn prune(&mut self, vm: &Vm) {
        const MAX_ICONS: usize = 512;
        const MAX_D3D_IMAGES: usize = 256;
        const MAX_AGE_FRAMES: u64 = 1800;
        let now = self.frame_no;
        self.icons
            .retain(|_, (_, used)| now.saturating_sub(*used) < MAX_AGE_FRAMES);
        if self.icons.len() > MAX_ICONS {
            let mut ages: Vec<u64> = self.icons.values().map(|(_, used)| *used).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() - MAX_ICONS];
            self.icons.retain(|_, (_, used)| *used >= cutoff);
        }
        let arena = &vm.arena;
        self.d3d_images.retain(|id, (_, _, used)| {
            let alive = arena.get(*id).map(|o| !o.invalidated).unwrap_or(false);
            alive && now.saturating_sub(*used) < MAX_AGE_FRAMES
        });
        if self.d3d_images.len() > MAX_D3D_IMAGES {
            let mut ages: Vec<u64> = self.d3d_images.values().map(|(_, _, used)| *used).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() - MAX_D3D_IMAGES];
            self.d3d_images.retain(|_, (_, _, used)| *used >= cutoff);
        }
        const MAX_VIDEO_OVERLAYS: usize = 16;
        self.video_overlays.retain(|id, (_, _, used)| {
            let alive = arena.get(*id).map(|o| !o.invalidated).unwrap_or(false);
            alive && now.saturating_sub(*used) < MAX_AGE_FRAMES
        });
        if self.video_overlays.len() > MAX_VIDEO_OVERLAYS {
            let mut ages: Vec<u64> = self.video_overlays.values().map(|(_, _, used)| *used).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() - MAX_VIDEO_OVERLAYS];
            self.video_overlays.retain(|_, (_, _, used)| *used >= cutoff);
        }
    }
}

fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    const ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("krkr-d3d-gpu-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            }],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: FRAME_FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

fn blend_component(
    src: wgpu::BlendFactor,
    dst: wgpu::BlendFactor,
    op: wgpu::BlendOperation,
) -> wgpu::BlendComponent {
    wgpu::BlendComponent {
        src_factor: src,
        dst_factor: dst,
        operation: op,
    }
}

fn create_pipelines(device: &wgpu::Device) -> GpuPipelines {
    use wgpu::BlendFactor as F;
    use wgpu::BlendOperation as O;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("krkr-d3d-gpu-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("krkr-d3d-gpu-bind-layout"),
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
        label: Some("krkr-d3d-gpu-pipeline-layout"),
        bind_group_layouts: &[&layout],
        push_constant_ranges: &[],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("krkr-d3d-gpu-sampler"),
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

    // Emote mesh pipelines (reference meshPipelines_[4]):
    // 0 normal, 1 multiply, 2 color/solid, 3 add.
    let normal = Some(wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
        alpha: blend_component(F::One, F::One, O::Max),
    });
    let multiply = Some(wgpu::BlendState {
        color: blend_component(F::Dst, F::One, O::Add),
        alpha: blend_component(F::Zero, F::One, O::Add),
    });
    let color = None;
    let add = Some(wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::One, O::Add),
        alpha: blend_component(F::One, F::One, O::Add),
    });
    // Mask targets accumulate coverage in the alpha channel with straight
    // alpha-over blending (reference `SwEmoteHost` mask rasterisation).
    let mask_over = Some(wgpu::BlendState {
        color: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
        alpha: blend_component(F::One, F::OneMinusSrcAlpha, O::Add),
    });
    let mesh = vec![
        make_pipeline(device, &pipeline_layout, &shader, normal),
        make_pipeline(device, &pipeline_layout, &shader, multiply),
        make_pipeline(device, &pipeline_layout, &shader, color),
        make_pipeline(device, &pipeline_layout, &shader, add),
        make_pipeline(device, &pipeline_layout, &shader, mask_over),
    ];

    // RenderManager layer pipelines (reference layerPipelines_[9]):
    // 0 copy/fill/copyopaque, 1 alpha/constalpha, 2 add, 3 sub, 4 mul,
    // 5 mul_hda, 6 copycolor, 7 copymask.
    let rm = vec![
        make_pipeline(device, &pipeline_layout, &shader, None),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
                alpha: blend_component(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::One, F::One, O::Add),
                alpha: blend_component(F::One, F::One, O::Add),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::One, F::One, O::ReverseSubtract),
                alpha: blend_component(F::One, F::One, O::ReverseSubtract),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::Dst, F::Zero, O::Add),
                alpha: blend_component(F::Zero, F::Zero, O::Add),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::Dst, F::Zero, O::Add),
                alpha: blend_component(F::One, F::Zero, O::Add),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::One, F::Zero, O::Add),
                alpha: blend_component(F::Zero, F::One, O::Add),
            }),
        ),
        make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(wgpu::BlendState {
                color: blend_component(F::Zero, F::One, O::Add),
                alpha: blend_component(F::One, F::Zero, O::Add),
            }),
        ),
    ];

    GpuPipelines {
        layout,
        sampler,
        mesh,
        rm,
    }
}

fn rm_pipeline_index(method: i32) -> usize {
    match method {
        RM_ALPHA | RM_CONSTALPHA => 1,
        RM_ADD => 2,
        RM_SUB => 3,
        RM_MUL => 4,
        RM_MUL_HDA => 5,
        RM_COPYCOLOR => 6,
        RM_COPYMASK => 7,
        _ => 0,
    }
}

fn mesh_pipeline_index(mode: i32) -> usize {
    match mode {
        1 | 4 => 1,
        21 => 2,
        3 | 17 | 20 => 3,
        _ => 0,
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
        label: Some("krkr-d3d-gpu-image"),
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
        write_rgba(host, &texture, width, height, px);
    }
    GpuImage {
        width,
        height,
        texture,
        view,
    }
}

fn write_rgba(host: &WgpuHost, texture: &wgpu::Texture, width: u32, height: u32, pixels: &[u8]) {
    let need = (width as usize) * (height as usize) * 4;
    if pixels.len() < need {
        return;
    }
    host.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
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

fn blank_view(host: &WgpuHost, gpu: &mut GpuDeviceState) -> wgpu::TextureView {
    if gpu.blank.is_none() {
        let img = create_image(
            host,
            1,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING,
            Some(&[255u8, 255, 255, 255]),
        );
        gpu.blank = Some(img);
    }
    gpu.blank.as_ref().unwrap().view.clone()
}

fn d3d_image_view(
    vm: &Vm,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    img_id: ObjId,
    width: u32,
    height: u32,
    version: u64,
    pixels: Option<&[u8]>,
) -> Option<wgpu::TextureView> {
    let now = gpu.frame_no;
    if let Some((v, img, used)) = gpu.d3d_images.get_mut(&img_id) {
        if *v == version && img.width == width && img.height == height {
            *used = now;
            return Some(img.view.clone());
        }
    }
    let px = pixels?;
    let img = create_image(
        host,
        width,
        height,
        wgpu::TextureUsages::TEXTURE_BINDING,
        Some(px),
    );
    let view = img.view.clone();
    gpu.d3d_images.insert(img_id, (version, img, now));
    let _ = vm;
    Some(view)
}

fn ensure_mask(
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    slot: usize,
    width: u32,
    height: u32,
) -> wgpu::TextureView {
    let needs_new = match gpu.masks.get(&slot) {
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
        gpu.masks.insert(slot, img);
    }
    let view = gpu.masks.get(&slot).unwrap().view.clone();
    view
}

fn upload_fullscreen_quad() -> (Vec<[f32; 4]>, Vec<u16>) {
    // wgpu NDC: y=+1 is top; uv (0,0) samples texture top-left row.
    let verts = vec![
        [-1.0, 1.0, 0.0, 0.0],
        [1.0, 1.0, 1.0, 0.0],
        [1.0, -1.0, 1.0, 1.0],
        [-1.0, -1.0, 0.0, 1.0],
    ];
    (verts, vec![0, 1, 2, 2, 3, 0])
}

struct GpuEmoteHost<'a> {
    host: &'a WgpuHost,
    gpu: &'a mut GpuDeviceState,
    batch: &'a mut GpuBatch,
    out_key: TargetKey,
    width: u32,
    height: u32,
    icon_views: Vec<(wgpu::TextureView, u32, u32, usize)>,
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
        let now = self.gpu.frame_no;
        if !self.gpu.icons.contains_key(&key) {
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
            self.gpu.icons.insert(key, (img, now));
        }
        let (img, used) = self.gpu.icons.get_mut(&key)?;
        *used = now;
        let entry = (img.view.clone(), img.width, img.height, key.2);
        self.icon_views.push(entry);
        Some(self.icon_views.len() - 1)
    }

    fn set_target(&mut self, target: usize) {
        if target == TARGET_MAIN {
            self.cur_target = self.out_key;
        } else if let Some(slot) = target.checked_sub(MASK_TARGET_BASE) {
            if slot < MASK_SLOT_COUNT {
                ensure_mask(self.host, self.gpu, slot, self.width, self.height);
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
        let Some((view, _tw, _th, _)) = self.icon_views.get(texture).cloned() else {
            return;
        };
        let mask = self.mask_slot.and_then(|slot| {
            self.gpu.masks.get(&slot).map(|m| m.view.clone())
        });
        let verts: Vec<[f32; 4]> = vertices
            .iter()
            .map(|v| [v.x, -v.y, v.u, v.v])
            .collect();
        let (target_w, target_h) = match self.cur_target {
            TargetKey::Mask(slot) => self
                .gpu
                .masks
                .get(&slot)
                .map(|m| (m.width, m.height))
                .unwrap_or((self.width, self.height)),
            TargetKey::Out | TargetKey::Prev => (self.width, self.height),
        };
        let blend = if matches!(self.cur_target, TargetKey::Mask(_)) {
            4
        } else {
            mesh_pipeline_index(self.blend_mode)
        };
        let uniform_color = if self.blend_mode == 21 {
            self.uniform_color
        } else {
            None
        };
        self.batch.push(GpuDraw {
            target: self.cur_target,
            blend: BlendKind::Mesh(blend),
            texture: view,
            mask,
            vertices: verts,
            indices: indices.to_vec(),
            opacity,
            uniform_color,
            color_modulation,
            method: -1.0,
            target_size: (target_w, target_h),
        });
    }

    fn clear_target(&mut self, target: usize) {
        if target == TARGET_MAIN {
            self.batch.clear(self.out_key, [0.0, 0.0, 0.0, 0.0]);
        } else if let Some(slot) = target.checked_sub(MASK_TARGET_BASE) {
            if slot < MASK_SLOT_COUNT {
                ensure_mask(self.host, self.gpu, slot, self.width, self.height);
                self.batch.clear(TargetKey::Mask(slot), [0.0, 0.0, 0.0, 0.0]);
            }
        }
    }

    fn log(&mut self, message: &str) {
        krkr_core::util::log_line(&format!("[d3d-emote-gpu] {}", message));
    }
}

fn record_emote(
    vm: &mut Vm,
    eid: ObjId,
    matrix: &[f32; 16],
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    batch: &mut GpuBatch,
    out_key: TargetKey,
    ow: u32,
    oh: u32,
) {
    let (core, dev_w, dev_h, show) = {
        let Ok(st) = vm.native_state::<D3DEmotePlayerState>(eid) else {
            return;
        };
        let Some(core) = st.core else { return };
        let (mut dw, mut dh) = (0i64, 0i64);
        if let Some(dev) = st.device {
            if let Ok(dst) = vm.native_state::<D3DDeviceState>(dev) {
                dw = dst.width;
                dh = dst.height;
            }
        }
        (core, dw, dh, st.show)
    };
    if !show {
        return;
    }
    let w = if dev_w > 0 { dev_w as u32 } else { ow };
    let h = if dev_h > 0 { dev_h as u32 } else { oh };
    let layer_mat = Matrix4::from_values(
        matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5], matrix[6], matrix[7],
        matrix[8], matrix[9], matrix[10], matrix[11], matrix[12], matrix[13], matrix[14],
        matrix[15],
    );
    let transform = emote_translate(&Matrix4::identity(), w as f32 * 0.5, h as f32 * 0.5, 0.0)
        .mul_mat4(&layer_mat);
    let Ok(Some((hit, limit))) =
        crate::emoteplayer::d3d_emote_prepare(vm, core, w as usize, h as usize, transform)
    else {
        return;
    };
    {
        let mut emote_host = GpuEmoteHost {
            host,
            gpu,
            batch,
            out_key,
            width: w,
            height: h,
            icon_views: Vec::new(),
            cur_target: out_key,
            mask_slot: None,
            blend_mode: 0,
            uniform_color: None,
        };
        let mut pool = EmoteMaskPool::default();
        if crate::emoteplayer::d3d_emote_draw_host(vm, core, &mut emote_host, limit, &mut pool)
            .is_err()
        {
            return;
        }
    }
    if let Ok(st) = vm.native_state_mut::<D3DEmotePlayerState>(eid) {
        st.hit = Some(hit);
        st.animating = hit.animating;
    }
}

fn record_layer(
    vm: &mut Vm,
    dev: ObjId,
    lid: ObjId,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    batch: &mut GpuBatch,
    out_key: TargetKey,
    ow: u32,
    oh: u32,
) {
    let (matrix, pictures, emote_players, offset_x, offset_y, dev_w, dev_h) = {
        let Ok(lst) = vm.native_state::<D3DLayerState>(lid) else {
            return;
        };
        let Ok(dst) = vm.native_state::<D3DDeviceState>(dev) else {
            return;
        };
        (
            lst.matrix,
            lst.pictures.clone(),
            lst.emote_players.clone(),
            dst.offset_x,
            dst.offset_y,
            dst.width,
            dst.height,
        )
    };
    let tw = if dev_w > 0 { dev_w as f32 } else { ow as f32 };
    let th = if dev_h > 0 { dev_h as f32 } else { oh as f32 };
    for pid in pictures {
        if vm.arena.get(pid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let pic = match vm.native_state::<D3DPictureState>(pid) {
            Ok(p) => (
                p.image,
                p.src_x,
                p.src_y,
                p.src_w,
                p.src_h,
                p.dst_x,
                p.dst_y,
                p.blend_mode,
                p.opacity,
                p.coord_x,
                p.coord_y,
            ),
            Err(_) => continue,
        };
        let (image, src_x, src_y, src_w, src_h, dst_x, dst_y, blend_mode, opacity_i, coord_x, coord_y) = pic;
        let Some(img_id) = image else { continue };
        if vm.arena.get(img_id).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let (iw, ih, version) = match vm.native_state::<D3DImageState>(img_id) {
            Ok(img) => (img.width, img.height, img.version),
            Err(_) => continue,
        };
        if iw <= 0 || ih <= 0 {
            continue;
        }
        let opacity = opacity_i as f32 / 255.0;
        if opacity <= 0.0 || src_w <= 0 || src_h <= 0 {
            continue;
        }
        let local = D3DPictureState {
            layer: None,
            image: None,
            src_x,
            src_y,
            src_w,
            src_h,
            dst_x,
            dst_y,
            blend_mode,
            opacity: opacity_i,
            coord_x,
            coord_y,
        };
        let sw = iw as f32;
        let sh = ih as f32;
        let quad = d3d_picture_quad(&matrix, &local, offset_x, offset_y, sw, sh, tw, th);
        let now = gpu.frame_no;
        let cached = gpu.d3d_images.get_mut(&img_id).and_then(|(v, img, used)| {
            if *v == version && img.width == iw as u32 && img.height == ih as u32 {
                *used = now;
                Some(img.view.clone())
            } else {
                None
            }
        });
        let view = if let Some(v) = cached {
            Some(v)
        } else {
            let pixels_guard = match vm.native_state::<D3DImageState>(img_id) {
                Ok(img) if img.pixels.len() >= (iw as usize) * (ih as usize) * 4 => {
                    Some(img.pixels.clone())
                }
                _ => None,
            };
            d3d_image_view(
                vm,
                host,
                gpu,
                img_id,
                iw as u32,
                ih as u32,
                version,
                pixels_guard.as_deref(),
            )
        };
        let Some(view) = view else { continue };
        let verts: Vec<[f32; 4]> = quad.iter().map(|v| [v.x, -v.y, v.u, v.v]).collect();
        let mesh_mode = match blend_mode {
            5 => 1,
            3 | 12 => 3,
            _ => 0,
        };
        let blend = mesh_pipeline_index(mesh_mode);
        batch.push(GpuDraw {
            target: out_key,
            blend: BlendKind::Mesh(blend),
            texture: view,
            mask: None,
            vertices: verts,
            indices: vec![0, 1, 2, 2, 3, 0],
            opacity,
            uniform_color: None,
            color_modulation: [1.0; 4],
            method: -1.0,
            target_size: (ow, oh),
        });
    }
    for eid in emote_players {
        if vm.arena.get(eid).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        record_emote(vm, eid, &matrix, host, gpu, batch, out_key, ow, oh);
    }
}

fn upload_manager_page(
    vm: &mut Vm,
    win: ObjId,
    root_idx: usize,
    ow: u32,
    oh: u32,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
) -> Option<wgpu::TextureView> {
    let roots = window_root_layers(vm, win);
    if root_idx >= roots.len() {
        return None;
    }
    let pixels = composite_root_layer_rgba(vm, roots[root_idx], ow as usize, oh as usize);
    if pixels.len() != (ow as usize) * (oh as usize) * 4 {
        return None;
    }
    let key = root_idx as i64;
    let need_new = match gpu.managers.get(&key) {
        Some(m) => m.width != ow || m.height != oh,
        None => true,
    };
    if need_new {
        let img = create_image(
            host,
            ow,
            oh,
            wgpu::TextureUsages::TEXTURE_BINDING,
            None,
        );
        gpu.managers.insert(key, img);
    }
    let img = gpu.managers.get(&key)?;
    write_rgba(host, &img.texture, ow, oh, &pixels);
    Some(img.view.clone())
}

fn record_layer_manager(
    vm: &mut Vm,
    win: ObjId,
    root_idx: i64,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    batch: &mut GpuBatch,
    out_key: TargetKey,
    ow: u32,
    oh: u32,
) {
    if root_idx < 0 {
        return;
    }
    let Some(view) = upload_manager_page(vm, win, root_idx as usize, ow, oh, host, gpu) else {
        return;
    };
    let (verts, indices) = upload_fullscreen_quad();
    batch.push(GpuDraw {
        target: out_key,
        blend: BlendKind::Rm(rm_pipeline_index(RM_ALPHA)),
        texture: view,
        mask: None,
        vertices: verts,
        indices,
        opacity: 1.0,
        uniform_color: None,
        color_modulation: [1.0; 4],
        method: RM_ALPHA as f32,
        target_size: (ow, oh),
    });
}

/// Composite active non-layer-mode `VideoOverlay` frames above the composed
/// window frame, matching the shared core overlay compositors.
fn record_video_overlays(
    vm: &mut Vm,
    win: ObjId,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    batch: &mut GpuBatch,
    out_key: TargetKey,
    ow: u32,
    oh: u32,
) {
    let Some(h) = host_handle(vm) else {
        return;
    };
    let ids = h.borrow().overlays.clone();
    if ids.is_empty() {
        return;
    }
    for id in ids {
        if vm.arena.get(id).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let Ok(st) = vm.native_state::<VideoOverlayState>(id) else {
            continue;
        };
        if st.mode == 1 || !st.visible || st.window != Some(win) {
            continue;
        }
        let Some(frame) = st.overlay_frame.as_ref() else {
            continue;
        };
        let sw = frame.width;
        let sh = frame.height;
        if sw == 0 || sh == 0 || frame.rgba.len() < (sw as usize) * (sh as usize) * 4 {
            continue;
        }
        let dw = if st.width > 0 { st.width as u32 } else { sw };
        let dh = if st.height > 0 { st.height as u32 } else { sh };
        if dw == 0 || dh == 0 {
            continue;
        }
        let version = st.overlay_version;
        let now = gpu.frame_no;
        let view = match gpu.video_overlays.get_mut(&id) {
            Some((v, img, used)) if *v == version && img.width == sw && img.height == sh => {
                *used = now;
                img.view.clone()
            }
            _ => {
                let img = create_image(
                    host,
                    sw,
                    sh,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                    Some(&frame.rgba),
                );
                let view = img.view.clone();
                gpu.video_overlays.insert(id, (version, img, now));
                view
            }
        };
        let x0 = st.left as f32;
        let y0 = st.top as f32;
        let x1 = x0 + dw as f32;
        let y1 = y0 + dh as f32;
        let nx0 = x0 / ow as f32 * 2.0 - 1.0;
        let nx1 = x1 / ow as f32 * 2.0 - 1.0;
        let ny0 = 1.0 - y0 / oh as f32 * 2.0;
        let ny1 = 1.0 - y1 / oh as f32 * 2.0;
        let vertices = vec![
            [nx0, ny0, 0.0, 0.0],
            [nx1, ny0, 1.0, 0.0],
            [nx1, ny1, 1.0, 1.0],
            [nx0, ny1, 0.0, 1.0],
        ];
        batch.push(GpuDraw {
            target: out_key,
            blend: BlendKind::Rm(rm_pipeline_index(RM_COPYOPAQUE)),
            texture: view,
            mask: None,
            vertices,
            indices: vec![0, 1, 2, 2, 3, 0],
            opacity: 1.0,
            uniform_color: None,
            color_modulation: [1.0; 4],
            method: RM_COPYOPAQUE as f32,
            target_size: (ow, oh),
        });
    }
}

fn execute_batch(
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    batch: &GpuBatch,
    out_key: TargetKey,
    out_view: &wgpu::TextureView,
    ow: u32,
    oh: u32,
) -> Result<(), TjsThrow> {
    let blank = blank_view(host, gpu);
    let Some(pipelines) = gpu.pipelines.as_ref() else {
        return Ok(());
    };
    let device = host.device();
    let queue = host.queue();
    if batch.draws.is_empty() {
        // Still honor explicit clears (e.g. empty emote/frame).
        let latest = batch
            .clears
            .iter()
            .filter(|((k, _), _)| *k == out_key)
            .max_by_key(|((_, s), _)| *s)
            .map(|(_, c)| *c);
        if let Some(color) = latest {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("krkr-d3d-clear"),
            });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("krkr-d3d-clear-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: out_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: color[0],
                                g: color[1],
                                b: color[2],
                                a: color[3],
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
            }
            queue.submit(Some(encoder.finish()));
        }
        return Ok(());
    }

    let total_vertices: usize = batch.draws.iter().map(|d| d.vertices.len()).sum();
    let total_indices: usize = batch.draws.iter().map(|d| d.indices.len()).sum();
    let mut vb_data: Vec<f32> = Vec::with_capacity(total_vertices * 4);
    let mut ib_data: Vec<u32> = Vec::with_capacity(total_indices);
    let mut utexts: Vec<Vec<u8>> = Vec::with_capacity(batch.draws.len());
    struct Meta {
        blend: BlendKind,
        texture: wgpu::TextureView,
        mask: Option<wgpu::TextureView>,
        first_index: u32,
        index_count: u32,
    }
    let mut metas: Vec<Meta> = Vec::with_capacity(batch.draws.len());
    for d in &batch.draws {
        let base = (vb_data.len() / 4) as u32;
        for v in &d.vertices {
            vb_data.extend_from_slice(v);
        }
        let first_index = ib_data.len() as u32;
        for &idx in &d.indices {
            ib_data.push(base + idx as u32);
        }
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
        write_f(11, d.method);
        write_f(14, d.target_size.0 as f32);
        write_f(15, d.target_size.1 as f32);
        utexts.push(ub.to_vec());
        metas.push(Meta {
            blend: d.blend,
            texture: d.texture.clone(),
            mask: d.mask.clone(),
            first_index,
            index_count: d.indices.len() as u32,
        });
    }
    let vbuf_bytes: Vec<u8> = unsafe {
        std::slice::from_raw_parts(vb_data.as_ptr() as *const u8, vb_data.len() * 4).to_vec()
    };
    let ibuf_bytes: Vec<u8> = unsafe {
        std::slice::from_raw_parts(ib_data.as_ptr() as *const u8, ib_data.len() * 4).to_vec()
    };
    let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("krkr-d3d-gpu-vb"),
        size: (vbuf_bytes.len().max(4)) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&vbuf, 0, &vbuf_bytes);
    let ibuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("krkr-d3d-gpu-ib"),
        size: (ibuf_bytes.len().max(4)) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&ibuf, 0, &ibuf_bytes);

    // Uniform buffers + bind groups per draw.
    let mut ubufs: Vec<wgpu::Buffer> = Vec::with_capacity(batch.draws.len());
    let mut bgs: Vec<wgpu::BindGroup> = Vec::with_capacity(batch.draws.len());
    for (i, ub) in utexts.iter().enumerate() {
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("krkr-d3d-gpu-ub"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, ub);
        let mask_view = metas[i].mask.as_ref().unwrap_or(&blank);
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("krkr-d3d-gpu-bg"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&metas[i].texture),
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
        ubufs.push(ubuf);
        bgs.push(bg);
    }

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("krkr-d3d-gpu-encoder"),
    });
    let mut started: Vec<(TargetKey, u32)> = Vec::new();
    let mut i = 0usize;
    while i < batch.draws.len() {
        let key = batch.draws[i].target;
        let seq = batch.draw_seq[i];
        let mut end = i + 1;
        while end < batch.draws.len()
            && batch.draws[end].target == key
            && batch.draw_seq[end] == seq
        {
            end += 1;
        }
        let (view, _vw, _vh) = match key {
            TargetKey::Out => (out_view.clone(), ow, oh),
            TargetKey::Prev => match gpu.prev.as_ref() {
                Some(f) => (f.view.clone(), f.width, f.height),
                None => {
                    i = end;
                    continue;
                }
            },
            TargetKey::Mask(slot) => match gpu.masks.get(&slot) {
                Some(m) => (m.view.clone(), m.width, m.height),
                None => {
                    i = end;
                    continue;
                }
            },
        };
        let first_pass = !started.contains(&(key, seq));
        if first_pass {
            started.push((key, seq));
        }
        let clear = if first_pass {
            Some(
                batch
                    .clears
                    .get(&(key, seq))
                    .copied()
                    .unwrap_or([0.0, 0.0, 0.0, 0.0]),
            )
        } else {
            None
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-d3d-gpu-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: match clear {
                            Some(c) => wgpu::LoadOp::Clear(wgpu::Color {
                                r: c[0],
                                g: c[1],
                                b: c[2],
                                a: c[3],
                            }),
                            None => wgpu::LoadOp::Load,
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_vertex_buffer(0, vbuf.slice(..));
            pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
            for k in i..end {
                let m = &metas[k];
                let (pipelines_arr, idx) = match m.blend {
                    BlendKind::Mesh(idx) => (&pipelines.mesh, idx),
                    BlendKind::Rm(idx) => (&pipelines.rm, idx),
                };
                let Some(pipe) = pipelines_arr.get(idx) else {
                    continue;
                };
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &bgs[k], &[]);
                pass.draw_indexed(
                    m.first_index..m.first_index + m.index_count,
                    0,
                    0..1,
                );
            }
        }
        i = end;
    }
    queue.submit(Some(encoder.finish()));
    // Keep buffers alive until submit (they are consumed here).
    drop(ubufs);
    Ok(())
}

fn compose_gpu_to(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    host: &WgpuHost,
    gpu: &mut GpuDeviceState,
    out_target: TargetKey, // Frame or Prev
    ow: u32,
    oh: u32,
    crossfade: bool,
    include_system_layer: bool,
) -> Result<(), TjsThrow> {
    gpu.ensure(host);
    gpu.frame_no = gpu.frame_no.wrapping_add(1);
    gpu.prune(vm);
    drive_layers_on_update(vm, dev, None)?;
    let (
        clear_color_argb,
        layer_draw_index,
        layer_manager_index,
        transition_active,
        progress,
    ) = {
        let st = vm.native_state::<D3DDeviceState>(dev)?;
        (
            st.clear_color,
            st.layer_draw_index,
            st.layer_manager_index,
            st.transition_active,
            st.transition_progress,
        )
    };

    let mut batch = GpuBatch::new();
    // Prepare/clear output target texture outside cache borrows.
    match out_target {
        TargetKey::Out => {
            let needs_new = match &gpu.frame {
                Some(f) => f.width != ow || f.height != oh,
                None => true,
            };
            if needs_new {
                gpu.frame = Some(host.create_frame_texture(ow, oh));
            }
        }
        TargetKey::Prev => {
            let needs_new = match &gpu.prev {
                Some(f) => f.width != ow || f.height != oh,
                None => true,
            };
            if needs_new {
                gpu.prev = Some(host.create_frame_texture(ow, oh));
            }
        }
        TargetKey::Mask(_) => {}
    }
    let out_view = match out_target {
        TargetKey::Out => gpu.frame.as_ref().unwrap().view.clone(),
        TargetKey::Prev => gpu.prev.as_ref().unwrap().view.clone(),
        TargetKey::Mask(_) => return Ok(()),
    };
    let r = ((clear_color_argb >> 16) & 0xff) as f64 / 255.0;
    let g = ((clear_color_argb >> 8) & 0xff) as f64 / 255.0;
    let b = (clear_color_argb & 0xff) as f64 / 255.0;
    let a = ((clear_color_argb >> 24) & 0xff) as f64 / 255.0;
    batch.clear(out_target, [r, g, b, a]);

    let (mut front, mut back) = collect_draw_layers(vm, dev);
    for l in front.drain(..) {
        record_layer(vm, dev, l.id, host, gpu, &mut batch, out_target, ow, oh);
    }
    let active_page = if transition_active {
        if layer_draw_index == 1 { 2 } else { 1 }
    } else {
        layer_draw_index
    };
    if transition_active || active_page == 2 {
        for l in back.drain(..) {
            record_layer(vm, dev, l.id, host, gpu, &mut batch, out_target, ow, oh);
        }
    }
    record_layer_manager(vm, win, active_page, host, gpu, &mut batch, out_target, ow, oh);
    if include_system_layer && layer_manager_index == 3 {
        record_layer_manager(vm, win, layer_manager_index, host, gpu, &mut batch, out_target, ow, oh);
    }
    if crossfade && transition_active {
        if let Some(prev) = &gpu.prev {
            if prev.width == ow && prev.height == oh && progress < 1.0 {
                let p = progress.clamp(0.0, 1.0) as f32;
                let (verts, indices) = upload_fullscreen_quad();
                batch.push(GpuDraw {
                    target: out_target,
                    blend: BlendKind::Mesh(mesh_pipeline_index(0)),
                    texture: prev.view.clone(),
                    mask: None,
                    vertices: verts,
                    indices,
                    opacity: 1.0 - p,
                    uniform_color: None,
                    color_modulation: [1.0; 4],
                    method: -1.0,
                    target_size: (ow, oh),
                });
            }
        }
    }
    record_video_overlays(vm, win, host, gpu, &mut batch, out_target, ow, oh);
    execute_batch(host, gpu, &batch, out_target, &out_view, ow, oh)?;
    Ok(())
}

fn gpu_state_for(vm: &mut Vm, dev: ObjId) -> Option<std::rc::Rc<std::cell::RefCell<GpuDeviceState>>> {
    let st = vm.native_state_mut::<D3DDeviceState>(dev).ok()?;
    if st.gpu.is_none() {
        st.gpu = Some(std::rc::Rc::new(std::cell::RefCell::new(
            GpuDeviceState::default(),
        )));
    }
    st.gpu.clone()
}

fn device_size(vm: &Vm, dev: ObjId) -> Option<(u32, u32)> {
    let st = vm.native_state::<D3DDeviceState>(dev).ok()?;
    let w = st.width.max(0) as u32;
    let h = st.height.max(0) as u32;
    if w == 0 || h == 0 {
        None
    } else {
        Some((w, h))
    }
}

pub(super) fn d3d_gpu_render(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    host: &std::sync::Arc<WgpuHost>,
) -> bool {
    if !gpu_enabled() {
        return false;
    }
    let Some((ow, oh)) = device_size(vm, dev) else {
        return false;
    };
    let Some(gpu_rc) = gpu_state_for(vm, dev) else {
        return false;
    };
    let mut gpu = gpu_rc.borrow_mut();
    let r = compose_gpu_to(vm, win, dev, host, &mut gpu, TargetKey::Out, ow, oh, true, true);
    if r.is_err() {
        return false;
    }
    if let Some(frame) = &gpu.frame {
        host.present_frame(frame);
        true
    } else {
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn d3d_gpu_capture(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    host: &std::sync::Arc<WgpuHost>,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_enabled() {
        return None;
    }
    let (ow, oh) = device_size(vm, dev)?;
    let gpu_rc = gpu_state_for(vm, dev)?;
    let mut gpu = gpu_rc.borrow_mut();
    compose_gpu_to(vm, win, dev, host, &mut gpu, TargetKey::Out, ow, oh, true, true).ok()?;
    let frame = gpu.frame.as_ref()?;
    let mut px = host.read_frame(frame)?;
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some((ow, oh, px))
}

/// wasm: WebGPU capture (the browser readback is awaited, not blocking).
#[cfg(target_arch = "wasm32")]
pub(super) async fn d3d_gpu_capture_async(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    host: &std::sync::Arc<WgpuHost>,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_enabled() {
        return None;
    }
    let (ow, oh) = device_size(vm, dev)?;
    let gpu_rc = gpu_state_for(vm, dev)?;
    let frame = {
        let mut gpu = gpu_rc.borrow_mut();
        compose_gpu_to(vm, win, dev, host, &mut gpu, TargetKey::Out, ow, oh, true, true).ok()?;
        gpu.frame.as_ref()?.clone()
    };
    let mut px = host.read_frame_async(&frame).await?;
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some((ow, oh, px))
}

/// GPU render for `D3DDeviceD3D.capture(layer, index >= 5000000)`.
#[cfg(target_arch = "wasm32")]
pub(super) fn d3d_gpu_capture_pixels(
    _vm: &mut Vm,
    _win: ObjId,
    _dev: ObjId,
    _include_system_layer: bool,
) -> Option<(u32, u32, Vec<u8>)> {
    // Sync script hook: the browser readback cannot block; the caller falls
    // back to the software compose path on wasm.
    None
}

/// GPU render for `D3DDeviceD3D.capture(layer, index >= 5000000)`.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn d3d_gpu_capture_pixels(
    vm: &mut Vm,
    win: ObjId,
    dev: ObjId,
    include_system_layer: bool,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_enabled() {
        return None;
    }
    let host = krkr_core::render::wgpu_ctx::ensure()?;
    let (ow, oh) = match vm.native_state::<D3DDeviceState>(dev) {
        Ok(st) => (st.width.max(0) as u32, st.height.max(0) as u32),
        Err(_) => return None,
    };
    if ow == 0 || oh == 0 {
        return None;
    }
    let gpu_rc = gpu_state_for(vm, dev)?;
    let mut gpu = gpu_rc.borrow_mut();
    compose_gpu_to(
        vm,
        win,
        dev,
        &host,
        &mut gpu,
        TargetKey::Out,
        ow,
        oh,
        false,
        include_system_layer,
    )
    .ok()?;
    let frame = gpu.frame.as_ref()?;
    let mut px = host.read_frame(frame)?;
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some((ow, oh, px))
}

/// GPU snapshot for `startTransition` (renders current frame into prev target).
pub(super) fn d3d_gpu_snapshot_prev(vm: &mut Vm, win: ObjId, dev: ObjId) -> bool {
    if !gpu_enabled() {
        return false;
    }
    let Some(host) = krkr_core::render::wgpu_ctx::ensure() else {
        return false;
    };
    let Some((ow, oh)) = device_size(vm, dev) else {
        return false;
    };
    let Some(gpu_rc) = gpu_state_for(vm, dev) else {
        return false;
    };
    let mut gpu = gpu_rc.borrow_mut();
    compose_gpu_to(vm, win, dev, &host, &mut gpu, TargetKey::Prev, ow, oh, false, true).is_ok()
}
