//! GPU compositor for the core `Layer` tree.
//!
//! Core layers keep their software RGBA bitmap (`LayerState::pixels`) as the
//! authoritative source (used by the software compositor, scripts and
//! plugins), and additionally gain a wgpu rendering path: unchanged layer
//! bitmaps are cached as GPU textures keyed by `pixel_version`, and the
//! visible window tree is composed with a single textured-quad pipeline.
//! Unsupported layer trees (transitions, exotic blend types, ...) fall back
//! to the software compositor, so behaviour stays compatible everywhere.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tjs2::{ObjId, Vm};

use crate::classes::layer_core::{window_root_layers, LayerState};
use crate::classes::window::GpuRootView;
use crate::render::layer_blend::{LT_ADDALPHA, LT_ALPHA, LT_BINDER, LT_OPAQUE};
use crate::render::wgpu_ctx::{FrameTexture, WgpuHost, FRAME_FORMAT};

const MAX_TEXTURE_AGE_FRAMES: u64 = 1800;
const MAX_CACHE_BYTES: usize = 192 * 1024 * 1024;

const SHADER: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) extra: vec2<f32>,
};

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) extra: vec2<f32>,
) -> VsOut {
    var out: VsOut;
    out.pos = vec4<f32>(pos, 0.0, 1.0);
    out.uv = uv;
    out.extra = extra;
    return out;
}

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let op = in.extra.x;
    let mode = in.extra.y;
    // WebGPU forbids textureSample in non-uniform control flow (mode is a
    // flat varying), so sample once up front and branch on the result.
    let c = textureSample(tex, samp, in.uv);
    if (mode > 3.5) {
        return vec4<f32>(c.rgb * op, c.a * op);
    }
    if (mode > 2.5) {
        return vec4<f32>(c.rgb, op);
    }
    if (mode > 1.5) {
        return vec4<f32>(0.0, 0.0, 0.0, op);
    }
    if (mode > 0.5) {
        return vec4<f32>(c.rgb, 1.0);
    }
    return vec4<f32>(c.rgb, c.a * op);
}
"#;

const ATTRS: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2];

fn gpu_layers_enabled() -> bool {
    if std::env::var("KRKR_RS_RENDER")
        .map(|v| v.eq_ignore_ascii_case("software"))
        .unwrap_or(false)
    {
        return false;
    }
    !std::env::var("KRKR_RS_GPULAYERS")
        .map(|v| v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("software"))
        .unwrap_or(false)
}

use std::sync::atomic::AtomicU64;
static WL_PROF_CALLS: AtomicU64 = AtomicU64::new(0);
static WL_PROF_REFRESH: AtomicU64 = AtomicU64::new(0);
static WL_PROF_RERENDER: AtomicU64 = AtomicU64::new(0);
static WL_PROF_COLLECT: AtomicU64 = AtomicU64::new(0);
static WL_PROF_CLONE: AtomicU64 = AtomicU64::new(0);
static WL_PROF_SIG: AtomicU64 = AtomicU64::new(0);
static WL_PROF_BIND: AtomicU64 = AtomicU64::new(0);
static WL_PROF_DRAW: AtomicU64 = AtomicU64::new(0);

struct Pipelines {
    pipeline: wgpu::RenderPipeline,
    pipeline_add: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blank_bind_group: wgpu::BindGroup,
    /// Owns the 1x1 placeholder texture backing `blank_bind_group`.
    #[allow(dead_code)]
    blank_texture: wgpu::Texture,
}

struct CachedLayer {
    version: u64,
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    bytes: usize,
    used: u64,
}

struct GpuLayersState {
    host_key: usize,
    pipelines: Option<Pipelines>,
    frame: Option<FrameTexture>,
    root_frames: HashMap<ObjId, FrameTexture>,
    root_sigs: HashMap<ObjId, (u64, FrameTexture)>,
    root_draws: HashMap<ObjId, (u64, Vec<LayerDraw>)>,
    textures: HashMap<ObjId, CachedLayer>,
    /// Bind groups for GPU-published layer frames, keyed by FrameTexture id.
    published_bgs: HashMap<u64, (u64, wgpu::BindGroup)>,
    total_bytes: usize,
    frame_no: u64,
}

impl Default for GpuLayersState {
    fn default() -> Self {
        GpuLayersState {
            host_key: 0,
            pipelines: None,
            frame: None,
            root_frames: HashMap::new(),
            root_sigs: HashMap::new(),
            root_draws: HashMap::new(),
            textures: HashMap::new(),
            published_bgs: HashMap::new(),
            total_bytes: 0,
            frame_no: 0,
        }
    }
}

static LAYERS_STATE: OnceLock<Mutex<GpuLayersState>> = OnceLock::new();

fn layers_state() -> &'static Mutex<GpuLayersState> {
    LAYERS_STATE.get_or_init(|| Mutex::new(GpuLayersState::default()))
}

pub(crate) fn reset_cache() {
    if let Some(state) = LAYERS_STATE.get() {
        *state.lock().unwrap_or_else(|e| e.into_inner()) = GpuLayersState::default();
    }
    if let Some(m) = PUBLISHED_LAYERS.get() {
        m.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn create_texture(host: &WgpuHost, width: u32, height: u32) -> wgpu::Texture {
    host.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("krkr-layer-tex"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FRAME_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn upload_texture(host: &WgpuHost, texture: &wgpu::Texture, width: u32, height: u32, pixels: &[u8]) {
    let need = width as usize * height as usize * 4;
    if width == 0 || height == 0 || pixels.len() < need {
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

fn ensure_pipelines(host: &WgpuHost, st: &mut GpuLayersState) {
    if st.pipelines.is_some() {
        return;
    }
    let device = host.device();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("krkr-layers-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("krkr-layers-bind-layout"),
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
        label: Some("krkr-layers-pipeline-layout"),
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("krkr-layers-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::FilterMode::Nearest,
        lod_min_clamp: 0.0,
        lod_max_clamp: 0.0,
        compare: None,
        anisotropy_clamp: 1,
        border_color: None,
    });
    let make_pipeline = |blend: wgpu::BlendState| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("krkr-layers-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: 24,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            }],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: FRAME_FORMAT,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
        })
    };
    let pipeline = make_pipeline(wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        // Accumulate destination alpha so root-layer frames can be sampled as premultiplied RGBA textures.
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    });
    let pipeline_add = make_pipeline(wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    });
    let blank_texture = create_texture(host, 1, 1);
    upload_texture(host, &blank_texture, 1, 1, &[0, 0, 0, 0]);
    let blank_view = blank_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let blank_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("krkr-layers-blank-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&blank_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    st.pipelines = Some(Pipelines {
        pipeline,
        pipeline_add,
        bgl,
        sampler,
        blank_bind_group,
        blank_texture,
    });
}

#[derive(Clone)]
struct LayerDraw {
    id: ObjId,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    tex_w: u32,
    tex_h: u32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    opacity: u8,
    mode: f32,
    additive: bool,
    solid: bool,
    /// Per-frame CPU-composited bitmap (active layer transition). When set,
    /// the texture is uploaded from these pixels instead of `LayerState::pixels`.
    pixels: Option<Vec<u8>>,
}

struct OverlayDrawInfo {
    id: ObjId,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    tex_w: u32,
    tex_h: u32,
}

fn collect_overlay_draws(vm: &Vm, win: ObjId, _ow: u32, _oh: u32) -> Vec<OverlayDrawInfo> {
    let Some(h) = crate::main::host::host_handle(vm) else {
        return Vec::new();
    };
    let ids = h.borrow().overlays.clone();
    let mut out = Vec::new();
    for id in ids {
        if vm.arena.get(id).map(|o| o.invalidated).unwrap_or(true) {
            continue;
        }
        let Ok(st) = vm.native_state::<crate::classes::video::VideoOverlayState>(id) else {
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
        out.push(OverlayDrawInfo {
            id,
            x: st.left,
            y: st.top,
            w: dw,
            h: dh,
            tex_w: sw,
            tex_h: sh,
        });
    }
    out
}

fn build_overlay_vertices(overlays: &[(i64, i64, u32, u32)], ow: u32, oh: u32) -> Vec<f32> {
    let mut verts: Vec<f32> = Vec::with_capacity(overlays.len() * 36);
    let owf = ow as f32;
    let ohf = oh as f32;
    for &(x, y, w, h) in overlays {
        let x0 = x as f32;
        let y0 = y as f32;
        let x1 = x0 + w as f32;
        let y1 = y0 + h as f32;
        let nx0 = x0 / owf * 2.0 - 1.0;
        let nx1 = x1 / owf * 2.0 - 1.0;
        let ny0 = 1.0 - y0 / ohf * 2.0;
        let ny1 = 1.0 - y1 / ohf * 2.0;
        let mut push = |x: f32, y: f32, u: f32, v: f32| {
            verts.extend_from_slice(&[x, y, u, v, 1.0f32, 1.0f32]);
        };
        push(nx0, ny0, 0.0, 0.0);
        push(nx1, ny0, 1.0, 0.0);
        push(nx1, ny1, 1.0, 1.0);
        push(nx0, ny0, 0.0, 0.0);
        push(nx1, ny1, 1.0, 1.0);
        push(nx0, ny1, 0.0, 1.0);
    }
    verts
}

type ClipRect = (i64, i64, i64, i64);

fn intersect_clip(a: ClipRect, b: ClipRect) -> Option<ClipRect> {
    let l = a.0.max(b.0);
    let t = a.1.max(b.1);
    let r = a.2.min(b.2);
    let btm = a.3.min(b.3);
    if r > l && btm > t {
        Some((l, t, r, btm))
    } else {
        None
    }
}

fn push_textured_draw(
    out: &mut Vec<LayerDraw>,
    id: ObjId,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    tex_w: u32,
    tex_h: u32,
    mut u0: f32,
    mut v0: f32,
    mut u1: f32,
    mut v1: f32,
    opacity: u8,
    mode: f32,
    additive: bool,
    clip: ClipRect,
    pixels: Option<Vec<u8>>,
) {
    if w == 0 || h == 0 {
        return;
    }
    let x1 = x + w as i64;
    let y1 = y + h as i64;
    let Some((cx0, cy0, cx1, cy1)) = intersect_clip((x, y, x1, y1), clip) else {
        return;
    };
    if cx0 != x || cy0 != y || cx1 != x1 || cy1 != y1 {
        let fx0 = (cx0 - x) as f32 / w as f32;
        let fx1 = (cx1 - x) as f32 / w as f32;
        let fy0 = (cy0 - y) as f32 / h as f32;
        let fy1 = (cy1 - y) as f32 / h as f32;
        let du = u1 - u0;
        let dv = v1 - v0;
        u0 += du * fx0;
        u1 = u0 + du * (fx1 - fx0);
        v0 += dv * fy0;
        v1 = v0 + dv * (fy1 - fy0);
    }
    out.push(LayerDraw {
        id,
        x: cx0,
        y: cy0,
        w: (cx1 - cx0) as u32,
        h: (cy1 - cy0) as u32,
        tex_w,
        tex_h,
        u0,
        v0,
        u1,
        v1,
        opacity,
        mode,
        additive,
        solid: false,
        pixels,
    });
}

#[allow(clippy::too_many_arguments)]
fn push_solid_draw(
    out: &mut Vec<LayerDraw>,
    id: ObjId,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    opacity: u8,
    mode: f32,
    additive: bool,
    clip: ClipRect,
) {
    if w == 0 || h == 0 {
        return;
    }
    let x1 = x + w as i64;
    let y1 = y + h as i64;
    let Some((cx0, cy0, cx1, cy1)) = intersect_clip((x, y, x1, y1), clip) else {
        return;
    };
    out.push(LayerDraw {
        id,
        x: cx0,
        y: cy0,
        w: (cx1 - cx0) as u32,
        h: (cy1 - cy0) as u32,
        tex_w: 1,
        tex_h: 1,
        u0: 0.0,
        v0: 0.0,
        u1: 0.0,
        v1: 0.0,
        opacity,
        mode,
        additive,
        solid: true,
        pixels: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn collect_draws(
    vm: &Vm,
    id: ObjId,
    ox: i64,
    oy: i64,
    sx: f32,
    sy: f32,
    target: i64,
    op_scale: f32,
    clip: ClipRect,
    out: &mut Vec<LayerDraw>,
) -> bool {
    let Ok(st) = vm.native_state::<LayerState>(id) else {
        return true;
    };
    if !st.visible || st.opacity <= 0 {
        return true;
    }
    let ltype = st.layer_type;
    let ax = ox + (st.left as f32 * sx).round() as i64;
    let ay = oy + (st.top as f32 * sy).round() as i64;
    if ltype == LT_BINDER {
        // Binders are transparent containers with no own bounds; children are
        // drawn directly into the parent target with the parent's clip.
        for &c in &st.children {
            if !collect_draws(vm, c, ax, ay, sx, sy, target, op_scale, clip, out) {
                return false;
            }
        }
        return true;
    }
    let ww = st.width.max(0);
    let hh = st.height.max(0);
    let own_rect = (
        ax,
        ay,
        ax + (ww as f32 * sx).round().max(0.0) as i64,
        ay + (hh as f32 * sy).round().max(0.0) as i64,
    );
    let Some(clip) = intersect_clip(clip, own_rect) else {
        return true;
    };
    if ltype != LT_OPAQUE && ltype != LT_ALPHA && ltype != LT_ADDALPHA {
        return false;
    }
    if target != LT_OPAQUE && target != LT_ALPHA && target != LT_ADDALPHA {
        return false;
    }
    if target == LT_ALPHA && ltype == LT_ADDALPHA {
        return false;
    }
    let op = st.opacity.clamp(0, 255) as u8;
    let eff = (op as f32 * op_scale).round().clamp(0.0, 255.0) as u8;
    if eff == 0 {
        return true;
    }
    let force_alpha = target == LT_ALPHA && ltype == LT_OPAQUE;
    if st
        .transition
        .as_ref()
        .map(|t| t.active)
        .unwrap_or(false)
    {
        // Active transition: blend this layer on the CPU for the current
        // frame (texture transitions can use external handler plugins) and
        // hand the result to the GPU compositor as a transient texture.
        if let Some(cache) =
            crate::classes::layer_core::render_cache_raw(vm, id, true, false)
        {
            if cache.w > 0
                && cache.h > 0
                && cache.px.len() >= cache.w * cache.h * 4
                && ww > 0
                && hh > 0
            {
                let (mode, additive) = if force_alpha {
                    (0.0, false)
                } else {
                    match ltype {
                        LT_OPAQUE => (if eff == 255 { 1.0 } else { 3.0 }, false),
                        LT_ADDALPHA => (4.0, true),
                        _ => (0.0, false),
                    }
                };
                let ww_s = (ww as f32 * sx).round().max(1.0) as u32;
                let hh_s = (hh as f32 * sy).round().max(1.0) as u32;
                push_textured_draw(
                    out,
                    id,
                    ax,
                    ay,
                    ww_s,
                    hh_s,
                    cache.w as u32,
                    cache.h as u32,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    eff,
                    mode,
                    additive,
                    clip,
                    Some(cache.px),
                );
            }
        }
        return true;
    }
    if ltype == LT_OPAQUE && !st.children.is_empty() && eff < 255 {
        return false;
    }
    let iw = st.image_width.max(0);
    let ih = st.image_height.max(0);
    let has_image = iw > 0 && ih > 0 && st.pixels.len() >= (iw as usize) * (ih as usize) * 4;
    if has_image {
        // Image pixels within layer bounds (the cache crops the rest).
        let dx_in = st.image_left.max(0);
        let dy_in = st.image_top.max(0);
        let sx0 = (-st.image_left).max(0);
        let sy0 = (-st.image_top).max(0);
        let cw = (iw - sx0).min(ww - dx_in);
        let ch = (ih - sy0).min(hh - dy_in);
        let covers_full = dx_in == 0 && dy_in == 0 && cw == ww && ch == hh;
        if ltype == LT_OPAQUE && !st.children.is_empty() && !covers_full {
            return false;
        }
        let (mode, additive) = if force_alpha {
            (0.0, false)
        } else {
            match ltype {
                LT_OPAQUE => (if eff == 255 { 1.0 } else { 3.0 }, false),
                LT_ADDALPHA => (4.0, true),
                _ => (0.0, false),
            }
        };
        if cw > 0 && ch > 0 {
            let dx_s = ax + (dx_in as f32 * sx).round() as i64;
            let dy_s = ay + (dy_in as f32 * sy).round() as i64;
            let cw_s = (cw as f32 * sx).round().max(1.0) as u32;
            let ch_s = (ch as f32 * sy).round().max(1.0) as u32;
            push_textured_draw(
                out,
                id,
                dx_s,
                dy_s,
                cw_s,
                ch_s,
                iw as u32,
                ih as u32,
                sx0 as f32 / iw as f32,
                sy0 as f32 / ih as f32,
                (sx0 + cw) as f32 / iw as f32,
                (sy0 + ch) as f32 / ih as f32,
                eff,
                mode,
                additive,
                clip,
                None,
            );
        } else if ltype == LT_OPAQUE && ww > 0 && hh > 0 {
            let ww_s = (ww as f32 * sx).round().max(1.0) as u32;
            let hh_s = (hh as f32 * sy).round().max(1.0) as u32;
            push_solid_draw(out, id, ax, ay, ww_s, hh_s, eff, 2.0, false, clip);
        }
    } else if iw == 0 || ih == 0 {
        if ww > 0 && hh > 0 {
            if ltype == LT_OPAQUE {
                let ww_s = (ww as f32 * sx).round().max(1.0) as u32;
                let hh_s = (hh as f32 * sy).round().max(1.0) as u32;
                push_solid_draw(
                    out,
                    id,
                    ax,
                    ay,
                    ww_s,
                    hh_s,
                    eff,
                    if force_alpha { 0.0 } else { 2.0 },
                    false,
                    clip,
                );
            }
            // LT_ALPHA with no bitmap is fully transparent.
        }
    } else {
        return false;
    }
    if !st.children.is_empty() {
        let child_scale = op_scale * (op as f32 / 255.0);
        let child_target = if force_alpha { LT_ALPHA } else { ltype };
        for &c in &st.children {
            if !collect_draws(vm, c, ax, ay, sx, sy, child_target, child_scale, clip, out) {
                return false;
            }
        }
    }
    true
}

fn build_vertices(draws: &[LayerDraw], ow: u32, oh: u32) -> Vec<f32> {
    let mut verts: Vec<f32> = Vec::with_capacity(draws.len() * 36);
    let owf = ow as f32;
    let ohf = oh as f32;
    for d in draws {
        let x0 = d.x as f32;
        let y0 = d.y as f32;
        let x1 = x0 + d.w as f32;
        let y1 = y0 + d.h as f32;
        let nx0 = x0 / owf * 2.0 - 1.0;
        let nx1 = x1 / owf * 2.0 - 1.0;
        let ny0 = 1.0 - y0 / ohf * 2.0;
        let ny1 = 1.0 - y1 / ohf * 2.0;
        let op = d.opacity as f32 / 255.0;
        let mode = d.mode;
        let mut push = |x: f32, y: f32, u: f32, v: f32| {
            verts.extend_from_slice(&[x, y, u, v, op, mode]);
        };
        push(nx0, ny0, d.u0, d.v0);
        push(nx1, ny0, d.u1, d.v0);
        push(nx1, ny1, d.u1, d.v1);
        push(nx0, ny0, d.u0, d.v0);
        push(nx1, ny1, d.u1, d.v1);
        push(nx0, ny1, d.u0, d.v1);
    }
    verts
}

fn default_window_views(vm: &Vm, win: ObjId, ow: u32, oh: u32) -> Vec<GpuRootView> {
    window_root_layers(vm, win)
        .into_iter()
        .map(|root| {
            let (w, h) = vm
                .native_state::<LayerState>(root)
                .map(|s| (s.width.max(0), s.height.max(0)))
                .unwrap_or((ow as i64, oh as i64));
            GpuRootView {
                root,
                dest_x: 0,
                dest_y: 0,
                dest_w: if w > 0 { w } else { ow as i64 },
                dest_h: if h > 0 { h } else { oh as i64 },
                opacity: 255,
                target_type: LT_OPAQUE,
            }
        })
        .collect()
}

fn gpu_clear_color(argb: u32) -> wgpu::Color {
    wgpu::Color {
        r: ((argb >> 16) & 0xff) as f64 / 255.0,
        g: ((argb >> 8) & 0xff) as f64 / 255.0,
        b: (argb & 0xff) as f64 / 255.0,
        a: ((argb >> 24) & 0xff) as f64 / 255.0,
    }
}

struct PublishedLayerFrame {
    frame: FrameTexture,
    version: u64,
}

static PUBLISHED_LAYERS: OnceLock<Mutex<HashMap<ObjId, PublishedLayerFrame>>> = OnceLock::new();

fn published_layers() -> &'static Mutex<HashMap<ObjId, PublishedLayerFrame>> {
    PUBLISHED_LAYERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Publish a GPU-rendered frame for a core layer so the layer compositor can
/// sample it directly instead of uploading LayerState pixels.
pub fn publish_layer_frame(layer: ObjId, frame: FrameTexture, version: u64) {
    let mut m = published_layers().lock().unwrap_or_else(|e| e.into_inner());
    m.insert(layer, PublishedLayerFrame { frame, version });
}

fn prune_published_layers(vm: &Vm) {
    let mut m = published_layers().lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|id, _| vm.arena.get(*id).is_some());
}

/// Read back a published GPU frame into the layer's CPU bitmap when the bitmap
/// is still at the published version. Used by CPU consumers such as
/// `SeparateLayerAdaptor.assign`.
#[cfg(not(target_arch = "wasm32"))]
pub fn sync_published_layer_pixels(vm: &mut Vm, layer: ObjId) -> bool {
    let Some((frame, version)) = published_layers()
        .lock()
        .ok()
        .and_then(|m| m.get(&layer).map(|p| (p.frame.clone(), p.version)))
    else {
        return false;
    };
    let Ok(st) = vm.native_state::<LayerState>(layer) else {
        return false;
    };
    if st.pixel_version != version {
        return false;
    }
    let Some(host) = crate::render::wgpu_ctx::current() else {
        return false;
    };
    let Some(px) = host.read_frame(&frame) else {
        return false;
    };
    let need = (frame.width as usize) * (frame.height as usize) * 4;
    if px.len() != need {
        return false;
    }
    let Ok(st) = vm.native_state_mut::<LayerState>(layer) else {
        return false;
    };
    if st.pixel_version != version
        || st.image_width != frame.width as i64
        || st.image_height != frame.height as i64
    {
        return false;
    }
    st.pixels.clear();
    st.pixels.extend_from_slice(&px);
    st.touch_image();
    true
}

#[cfg(target_arch = "wasm32")]
pub fn sync_published_layer_pixels(_vm: &mut Vm, _layer: ObjId) -> bool {
    false
}

/// Read back every stale published layer frame into `LayerState::pixels`.
/// Called when rendering falls back to a CPU path (software compositor,
/// transitions, plugin draw-device fallback) so those paths see the current
/// GPU-rendered content.
pub fn sync_published_layers(vm: &mut Vm) {
    let ids: Vec<ObjId> = match published_layers().lock() {
        Ok(m) if m.is_empty() => return,
        Ok(m) => m.keys().copied().collect(),
        Err(e) => e.into_inner().keys().copied().collect(),
    };
    for id in ids {
        sync_published_layer_pixels(vm, id);
    }
}

/// Whether the active window's layer tree can be composed on the GPU right
/// now (every root passes `collect_draws`). When false the compositor falls
/// back to the CPU and reads `LayerState::pixels`, so GPU-direct drawing must
/// fall back to updating the layer bitmap instead of publishing a frame.
pub fn active_window_gpu_composite_supported(vm: &Vm) -> bool {
    if !gpu_layers_enabled() || !crate::render::wgpu_ctx::gpu_requested() {
        return false;
    }
    let Some(win) = crate::classes::layer_core::active_window_id(vm) else {
        return false;
    };
    let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
    if ow == 0 || oh == 0 {
        return false;
    }
    let mut views = default_window_views(vm, win, ow, oh);
    let has_draw_device = vm
        .native_state::<crate::classes::window::WindowState>(win)
        .map(|s| s.draw_device.is_some())
        .unwrap_or(false);
    if has_draw_device {
        // The plugin draw device renders each core root at canvas size through
        // `render_root_layer_frame`; unsupported roots fall back to CPU.
        let scaled: Vec<GpuRootView> = crate::classes::layer_core::window_root_layers(vm, win)
            .into_iter()
            .map(|root| GpuRootView {
                root,
                dest_x: 0,
                dest_y: 0,
                dest_w: ow as i64,
                dest_h: oh as i64,
                opacity: 255,
                target_type: LT_OPAQUE,
            })
            .collect();
        views.extend(scaled);
    }
    let mut draws: Vec<LayerDraw> = Vec::new();
    for v in &views {
        let Ok(lst) = vm.native_state::<LayerState>(v.root) else {
            continue;
        };
        let pw = lst.width.max(0);
        let ph = lst.height.max(0);
        if pw <= 0 || ph <= 0 || v.dest_w <= 0 || v.dest_h <= 0 {
            continue;
        }
        let sx = v.dest_w as f32 / pw as f32;
        let sy = v.dest_h as f32 / ph as f32;
        let op_scale = v.opacity.clamp(0, 255) as f32 / 255.0;
        let view_clip = (
            v.dest_x,
            v.dest_y,
            v.dest_x + v.dest_w,
            v.dest_y + v.dest_h,
        );
        if !collect_draws(
            vm,
            v.root,
            v.dest_x,
            v.dest_y,
            sx,
            sy,
            v.target_type,
            op_scale,
            view_clip,
            &mut draws,
        ) {
            return false;
        }
    }
    true
}

fn ensure_draw_bind_groups(
    vm: &Vm,
    host: &WgpuHost,
    st: &mut GpuLayersState,
    draws: &[LayerDraw],
    frame_no: u64,
) -> Vec<Option<wgpu::BindGroup>> {
    let device = host.device();
    let mut draw_bgs: Vec<Option<wgpu::BindGroup>> = Vec::with_capacity(draws.len());
    for d in draws {
        if d.solid {
            draw_bgs.push(Some(
                st.pipelines.as_ref().unwrap().blank_bind_group.clone(),
            ));
            continue;
        }
        let published_valid = published_layers()
            .lock()
            .ok()
            .and_then(|m| {
                m.get(&d.id)
                    .map(|p| (p.frame.width, p.frame.height, p.version))
            })
            .map(|(pw, ph, pver)| {
                // A published frame covers the whole layer image; the draw's
                // UV rect may still be a sub-rect clipped by ancestors.
                pw == d.tex_w
                    && ph == d.tex_h
                    && vm
                        .native_state::<LayerState>(d.id)
                        .map(|l| l.pixel_version == pver)
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if let Some(px) = d.pixels.as_ref().filter(|_| !published_valid) {
            let same_size = st
                .textures
                .get(&d.id)
                .map(|t| t.width == d.tex_w && t.height == d.tex_h)
                .unwrap_or(false);
            if same_size {
                if let Some(t) = st.textures.get_mut(&d.id) {
                    upload_texture(host, &t.texture, d.tex_w, d.tex_h, px);
                    t.used = frame_no;
                    t.version = u64::MAX;
                    draw_bgs.push(Some(t.bind_group.clone()));
                } else {
                    draw_bgs.push(None);
                }
            } else {
                let Some(st_pipelines) = st.pipelines.as_ref() else {
                    draw_bgs.push(None);
                    continue;
                };
                let bgl_ref = st_pipelines.bgl.clone();
                let sampler_ref = st_pipelines.sampler.clone();
                let tex = create_texture(host, d.tex_w, d.tex_h);
                upload_texture(host, &tex, d.tex_w, d.tex_h, px);
                if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static U: AtomicU64 = AtomicU64::new(0);
                    static B: AtomicU64 = AtomicU64::new(0);
                    U.fetch_add(1, Ordering::Relaxed);
                    B.fetch_add((d.tex_w as u64) * (d.tex_h as u64) * 4, Ordering::Relaxed);
                }
                let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("krkr-transition-bg"),
                    layout: &bgl_ref,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler_ref),
                        },
                    ],
                });
                let bytes = (d.tex_w as usize) * (d.tex_h as usize) * 4 + 512;
                if let Some(old) = st.textures.remove(&d.id) {
                    st.total_bytes = st.total_bytes.saturating_sub(old.bytes);
                }
                st.textures.insert(
                    d.id,
                    CachedLayer {
                        version: u64::MAX,
                        width: d.tex_w,
                        height: d.tex_h,
                        texture: tex,
                        bind_group: bg.clone(),
                        bytes,
                        used: frame_no,
                    },
                );
                st.total_bytes += bytes;
                draw_bgs.push(Some(bg));
            }
            continue;
        }
        if published_valid {
            let published = published_layers()
                .lock()
                .ok()
                .and_then(|m| m.get(&d.id).map(|p| p.frame.clone()));
            if let Some(frame) = published {
                let pipes = st
                    .pipelines
                    .as_ref()
                    .map(|p| (p.bgl.clone(), p.sampler.clone()));
                if let Some((bgl_ref, sampler_ref)) = pipes {
                    let bg = match st.published_bgs.entry(frame.id) {
                        std::collections::hash_map::Entry::Occupied(mut e) => {
                            e.get_mut().0 = frame_no;
                            e.get().1.clone()
                        }
                        std::collections::hash_map::Entry::Vacant(e) => {
                            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("krkr-published-layer-bg"),
                                layout: &bgl_ref,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: wgpu::BindingResource::TextureView(&frame.view),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: wgpu::BindingResource::Sampler(&sampler_ref),
                                    },
                                ],
                            });
                            e.insert((frame_no, bg.clone()));
                            bg
                        }
                    };
                    draw_bgs.push(Some(bg));
                    continue;
                }
            }
        }
        let Ok(lst) = vm.native_state::<LayerState>(d.id) else {
            draw_bgs.push(None);
            continue;
        };
        let version = lst.pixel_version;
        let need = match st.textures.get(&d.id) {
            Some(t) => t.version != version || t.width != d.tex_w || t.height != d.tex_h,
            None => true,
        };
        if need {
            // Reuse the cached texture + bind group when the size is unchanged:
            // animated layers refresh every frame, so creating a fresh texture
            // per frame would thrash GPU allocations.
            let same_size = st
                .textures
                .get(&d.id)
                .map(|t| t.width == d.tex_w && t.height == d.tex_h)
                .unwrap_or(false);
            if same_size {
                if let Some(t) = st.textures.get_mut(&d.id) {
                    upload_texture(host, &t.texture, d.tex_w, d.tex_h, &lst.pixels);
                    t.version = version;
                    t.used = frame_no;
                    draw_bgs.push(Some(t.bind_group.clone()));
                } else {
                    draw_bgs.push(None);
                }
                continue;
            }
            let Some(st_pipelines) = st.pipelines.as_ref() else {
                draw_bgs.push(None);
                continue;
            };
            let bgl_ref = st_pipelines.bgl.clone();
            let sampler_ref = st_pipelines.sampler.clone();
            let tex = create_texture(host, d.tex_w, d.tex_h);
            upload_texture(host, &tex, d.tex_w, d.tex_h, &lst.pixels);
            if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                use std::sync::atomic::{AtomicU64, Ordering};
                static U: AtomicU64 = AtomicU64::new(0);
                static B: AtomicU64 = AtomicU64::new(0);
                let u = U.fetch_add(1, Ordering::Relaxed) + 1;
                B.fetch_add((d.tex_w as u64) * (d.tex_h as u64) * 4, Ordering::Relaxed);
                if u % 60 == 1 {
                    eprintln!("[gpulayers] layer upload id={} name={:?} {}x{} ver={}", d.id.index(), lst.name, d.tex_w, d.tex_h, version);
                }
            }
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("krkr-layer-bg"),
                layout: &bgl_ref,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler_ref),
                    },
                ],
            });
            let bytes = (d.tex_w as usize) * (d.tex_h as usize) * 4 + 512;
            if let Some(old) = st.textures.remove(&d.id) {
                st.total_bytes = st.total_bytes.saturating_sub(old.bytes);
            }
            st.textures.insert(
                d.id,
                CachedLayer {
                    version,
                    width: d.tex_w,
                    height: d.tex_h,
                    texture: tex,
                    bind_group: bg.clone(),
                    bytes,
                    used: frame_no,
                },
            );
            st.total_bytes += bytes;
            draw_bgs.push(Some(bg));
        } else {
            if let Some(t) = st.textures.get_mut(&d.id) {
                t.used = frame_no;
            }
            draw_bgs.push(st.textures.get(&d.id).map(|t| t.bind_group.clone()));
        }
    }
    draw_bgs
}

/// Render one core layer tree (non-D3D layers) into a cached GPU frame
/// texture so draw-device compositors can sample it directly on the GPU.
/// Returns None for unsupported trees so callers can fall back to software.
pub fn render_root_layer_frame(
    vm: &Vm,
    root: ObjId,
    host: &WgpuHost,
    ow: u32,
    oh: u32,
) -> Option<FrameTexture> {
    if !gpu_layers_enabled() || ow == 0 || oh == 0 {
        return None;
    }
    prune_published_layers(vm);
    let lst = vm.native_state::<LayerState>(root).ok()?;
    let pw = lst.width.max(0);
    let ph = lst.height.max(0);
    if pw <= 0 || ph <= 0 {
        return None;
    }
    let sx = ow as f32 / pw as f32;
    let sy = oh as f32 / ph as f32;
    let t0 = crate::util::Instant::now();
    let mut st_guard = layers_state().lock().unwrap_or_else(|e| e.into_inner());
    let st = &mut *st_guard;
    let host_key = host as *const WgpuHost as usize;
    if st.host_key != host_key {
        *st = GpuLayersState {
            host_key,
            ..Default::default()
        };
    }
    st.frame_no = st.frame_no.wrapping_add(1);
    let _prof_on = std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some();
    let mut _t = crate::util::Instant::now();
    let refresh_draws = match st.root_draws.get(&root) {
        Some((last, cached)) => {
            st.frame_no.wrapping_sub(*last) >= 4
                || cached.iter().any(|d| d.pixels.is_some())
        }
        None => true,
    };
    let draws: Vec<LayerDraw> = if refresh_draws {
        if _prof_on { WL_PROF_REFRESH.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
        let mut d: Vec<LayerDraw> = Vec::new();
        if !collect_draws(
            vm,
            root,
            0,
            0,
            sx,
            sy,
            LT_OPAQUE,
            1.0,
            (0, 0, ow as i64, oh as i64),
            &mut d,
        ) {
            if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
                eprintln!("[gpulayers] root {:?} unsupported -> CPU fallback", root);
            }
            return None;
        }
        let cur = st.frame_no;
        if _prof_on { WL_PROF_COLLECT.fetch_add(_t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed); _t = crate::util::Instant::now(); }
        st.root_draws.insert(root, (cur, d.clone()));
        d
    } else {
        let d = st.root_draws
            .get(&root)
            .map(|(_, d)| d.clone())
            .unwrap_or_default();
        if _prof_on { WL_PROF_CLONE.fetch_add(_t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed); }
        d
    };
    if _prof_on {
        use std::sync::atomic::Ordering;
        static RN: AtomicU64 = AtomicU64::new(0);
        if RN.fetch_add(1, Ordering::Relaxed) % 600 == 0 {
            eprintln!("[gpulayers] root {:?} draws={}", root, draws.len());
        }
    }
    ensure_pipelines(host, st);
    let frame = match st.root_frames.get(&root) {
        Some(f) if f.width == ow && f.height == oh => f.clone(),
        _ => {
            let f = host.create_frame_texture(ow, oh);
            st.root_frames.insert(root, f.clone());
            f
        }
    };
    // Skip re-rendering when the layer tree draw list and layer versions are
    // unchanged since the last frame (static UI pages).
    if _prof_on { _t = crate::util::Instant::now(); }
    let sig: u64 = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for d in &draws {
            d.id.index().hash(&mut h);
            d.id.generation().hash(&mut h);
            (d.x, d.y, d.w, d.h, d.tex_w, d.tex_h).hash(&mut h);
            (d.u0.to_bits(), d.v0.to_bits(), d.u1.to_bits(), d.v1.to_bits()).hash(&mut h);
            (d.opacity, d.mode.to_bits(), d.additive, d.solid).hash(&mut h);
            d.pixels.is_some().hash(&mut h);
            if d.pixels.is_none() {
                if let Ok(lst) = vm.native_state::<LayerState>(d.id) {
                    lst.pixel_version.hash(&mut h);
                }
            }
        }
        h.finish()
    };
    if _prof_on {
        use std::sync::atomic::Ordering;
        WL_PROF_SIG.fetch_add(_t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        WL_PROF_CALLS.fetch_add(1, Ordering::Relaxed);
    }
    if let Some((old_sig, old_frame)) = st.root_sigs.get(&root) {
        if *old_sig == sig && old_frame.width == ow && old_frame.height == oh {
            return Some(frame);
        }
    }
    if _prof_on { _t = crate::util::Instant::now(); WL_PROF_RERENDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    let frame_no = st.frame_no;
    let t1 = crate::util::Instant::now();
    let draw_bgs = ensure_draw_bind_groups(vm, host, st, &draws, frame_no);
    let t_bind = t1.elapsed();
    if _prof_on { WL_PROF_BIND.fetch_add(t_bind.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed); _t = crate::util::Instant::now(); }
    let device = host.device();
    let queue = host.queue();
    let (pipeline, pipeline_add) = {
        let p = st.pipelines.as_ref().unwrap();
        (p.pipeline.clone(), p.pipeline_add.clone())
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("krkr-root-layer-encoder"),
    });
    if draws.is_empty() {
        {
            let _rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-root-layer-clear-pass"),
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
    } else {
        let verts = build_vertices(&draws, ow, oh);
        let mut vb_bytes: Vec<u8> = Vec::with_capacity(verts.len() * 4);
        for v in &verts {
            vb_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("krkr-root-layer-vb"),
            size: vb_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vbuf, 0, &vb_bytes);
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-root-layer-pass"),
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
            rp.set_vertex_buffer(0, vbuf.slice(..));
            for (i, bg) in draw_bgs.iter().enumerate() {
                let Some(bg) = bg else { continue };
                if draws[i].additive {
                    rp.set_pipeline(&pipeline_add);
                } else {
                    rp.set_pipeline(&pipeline);
                }
                rp.set_bind_group(0, bg, &[]);
                let first = (i * 6) as u32;
                rp.draw(first..first + 6, 0..1);
            }
        }
    }
    queue.submit(Some(encoder.finish()));
    if _prof_on {
        use std::sync::atomic::Ordering;
        WL_PROF_DRAW.fetch_add(_t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let n = WL_PROF_CALLS.load(Ordering::Relaxed);
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if n >= LAST.load(Ordering::Relaxed) + 120 {
            LAST.store(n, Ordering::Relaxed);
            let calls = n.max(1);
            let _ = calls;
            let k = 120u64;
            eprintln!(
                "[wlprof] calls={} refresh={} rerender={} collect={}us clone={}us sig={}us bind={}us draw={}us",
                n,
                WL_PROF_REFRESH.swap(0, Ordering::Relaxed),
                WL_PROF_RERENDER.swap(0, Ordering::Relaxed),
                WL_PROF_COLLECT.swap(0, Ordering::Relaxed) / k / 1000,
                WL_PROF_CLONE.swap(0, Ordering::Relaxed) / k / 1000,
                WL_PROF_SIG.swap(0, Ordering::Relaxed) / k / 1000,
                WL_PROF_BIND.swap(0, Ordering::Relaxed) / k / 1000,
                WL_PROF_DRAW.swap(0, Ordering::Relaxed) / k / 1000,
            );
        }
    }
    st.root_sigs.insert(root, (sig, frame.clone()));
    if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        static C: AtomicU64 = AtomicU64::new(0);
        static B: AtomicU64 = AtomicU64::new(0);
        static R: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed) + 1;
        C.fetch_add(t1.duration_since(t0).as_micros() as u64, Ordering::Relaxed);
        B.fetch_add(t_bind.as_micros() as u64, Ordering::Relaxed);
        R.fetch_add(t1.elapsed().as_micros() as u64, Ordering::Relaxed);
        if n % 60 == 0 {
            eprintln!("[gpulayers] frames={} collect={}us bind={}us draw={}us draws={}", n, C.swap(0, Ordering::Relaxed)/60, B.swap(0, Ordering::Relaxed)/60, R.swap(0, Ordering::Relaxed)/60, draws.len());
        }
    }
    Some(frame)
}

/// Render the active window's core layer tree with wgpu.
///
/// Returns `Some(frame)` when the tree was supported and rendered (the frame
/// is also presented when `present` is true and a surface exists), or `None`
/// when the caller should use the software compositor instead.
pub fn render_window_frame(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
    ow: u32,
    oh: u32,
    present: bool,
) -> Option<FrameTexture> {
    let views = default_window_views(vm, win, ow, oh);
    render_window_views(vm, win, host, ow, oh, &views, 0xFF000000, present)
}

/// Render an explicit multi-root drawing plan supplied by a draw-device
/// implementation through the generic wgpu layer renderer.
pub fn render_window_views(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
    ow: u32,
    oh: u32,
    views: &[GpuRootView],
    clear_color: u32,
    present: bool,
) -> Option<FrameTexture> {
    if !gpu_layers_enabled() || ow == 0 || oh == 0 {
        return None;
    }
    prune_published_layers(vm);
    let t_start = crate::util::Instant::now();
    let clear = gpu_clear_color(clear_color);
    let overlays = collect_overlay_draws(vm, win, ow, oh);
    let mut draws: Vec<LayerDraw> = Vec::new();
    for v in views {
        let Ok(lst) = vm.native_state::<LayerState>(v.root) else {
            continue;
        };
        let pw = lst.width.max(0);
        let ph = lst.height.max(0);
        if pw <= 0 || ph <= 0 || v.dest_w <= 0 || v.dest_h <= 0 {
            continue;
        }
        let sx = v.dest_w as f32 / pw as f32;
        let sy = v.dest_h as f32 / ph as f32;
        let op_scale = v.opacity.clamp(0, 255) as f32 / 255.0;
        let view_clip = (
            v.dest_x,
            v.dest_y,
            v.dest_x + v.dest_w,
            v.dest_y + v.dest_h,
        );
        if !collect_draws(
            vm,
            v.root,
            v.dest_x,
            v.dest_y,
            sx,
            sy,
            v.target_type,
            op_scale,
            view_clip,
            &mut draws,
        ) {
            return None;
        }
    }
    let mut st_guard = layers_state().lock().unwrap_or_else(|e| e.into_inner());
    let st = &mut *st_guard;
    let host_key = Arc::as_ptr(host) as usize;
    if st.host_key != host_key {
        *st = GpuLayersState {
            host_key,
            ..Default::default()
        };
    }
    ensure_pipelines(host, st);
    st.frame_no = st.frame_no.wrapping_add(1);
    let frame_no = st.frame_no;

    let device = host.device();
    let queue = host.queue();
    let (pipeline, pipeline_add) = {
        let p = st.pipelines.as_ref().unwrap();
        (p.pipeline.clone(), p.pipeline_add.clone())
    };

    let t_collect = t_start.elapsed();
    let t_bg0 = crate::util::Instant::now();
    // Ensure texture cache entries for each draw.
    let draw_bgs = ensure_draw_bind_groups(vm, host, st, &draws, frame_no);
    let t_bg = t_bg0.elapsed();
    if std::env::var_os("KRKR_RS_DEBUG_GPU_LAYERS").is_some() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        static D: AtomicU64 = AtomicU64::new(0);
        static B: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed) + 1;
        D.fetch_add(t_collect.as_micros() as u64, Ordering::Relaxed);
        B.fetch_add(t_bg.as_micros() as u64, Ordering::Relaxed);
        if n % 60 == 0 {
            eprintln!("[wl] frames={} draws={} collect_us={} bg_us={}", n, draws.len(), D.swap(0, Ordering::Relaxed)/60, B.swap(0, Ordering::Relaxed)/60);
        }
    }

    // Video overlay/mixer frames are drawn above the layer tree.
    let mut overlay_bgs: Vec<Option<wgpu::BindGroup>> = Vec::with_capacity(overlays.len());
    let mut overlay_quads: Vec<(i64, i64, u32, u32)> = Vec::with_capacity(overlays.len());
    for ov in &overlays {
        let Ok(vst) = vm.native_state::<crate::classes::video::VideoOverlayState>(ov.id) else {
            continue;
        };
        let Some(frame) = vst.overlay_frame.as_ref() else {
            continue;
        };
        let version = vst.overlay_version;
        let need = match st.textures.get(&ov.id) {
            Some(t) => t.version != version || t.width != ov.tex_w || t.height != ov.tex_h,
            None => true,
        };
        if need {
            let Some(st_pipelines) = st.pipelines.as_ref() else {
                continue;
            };
            let bgl_ref = st_pipelines.bgl.clone();
            let sampler_ref = st_pipelines.sampler.clone();
            let tex = create_texture(host, ov.tex_w, ov.tex_h);
            upload_texture(host, &tex, ov.tex_w, ov.tex_h, &frame.rgba);
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("krkr-overlay-bg"),
                layout: &bgl_ref,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler_ref),
                    },
                ],
            });
            let bytes = (ov.tex_w as usize) * (ov.tex_h as usize) * 4 + 512;
            if let Some(old) = st.textures.remove(&ov.id) {
                st.total_bytes = st.total_bytes.saturating_sub(old.bytes);
            }
            st.textures.insert(
                ov.id,
                CachedLayer {
                    version,
                    width: ov.tex_w,
                    height: ov.tex_h,
                    texture: tex,
                    bind_group: bg.clone(),
                    bytes,
                    used: frame_no,
                },
            );
            st.total_bytes += bytes;
            overlay_bgs.push(Some(bg));
        } else {
            if let Some(t) = st.textures.get_mut(&ov.id) {
                t.used = frame_no;
            }
            overlay_bgs.push(st.textures.get(&ov.id).map(|t| t.bind_group.clone()));
        }
        overlay_quads.push((ov.x, ov.y, ov.w, ov.h));
    }

    // Prune stale/dead entries and bound total GPU texture memory.
    st.textures
        .retain(|id, t| vm.arena.get(*id).is_some() && frame_no.saturating_sub(t.used) < MAX_TEXTURE_AGE_FRAMES);
    if frame_no % 120 == 0 {
        st.published_bgs
            .retain(|_, (used, _)| frame_no.saturating_sub(*used) < MAX_TEXTURE_AGE_FRAMES);
    }
    st.total_bytes = st.textures.values().map(|t| t.bytes).sum();
    while st.total_bytes > MAX_CACHE_BYTES {
        let victim = st
            .textures
            .iter()
            .filter(|(_, t)| t.used != frame_no)
            .min_by_key(|(_, t)| t.used)
            .map(|(id, _)| *id);
        match victim {
            Some(id) => {
                if let Some(old) = st.textures.remove(&id) {
                    st.total_bytes = st.total_bytes.saturating_sub(old.bytes);
                }
            }
            None => break,
        }
    }

    // Ensure frame texture.
    let need_new = match &st.frame {
        Some(f) => f.width != ow || f.height != oh,
        None => true,
    };
    if need_new {
        st.frame = Some(host.create_frame_texture(ow, oh));
    }
    let frame = st.frame.clone().unwrap();

    let mut verts = build_vertices(&draws, ow, oh);
    if !overlay_quads.is_empty() {
        verts.extend_from_slice(&build_overlay_vertices(&overlay_quads, ow, oh));
    }
    if verts.is_empty() {
        // Clear-only frame.
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("krkr-layers-clear"),
        });
        {
            let _rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-layers-clear-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        queue.submit(Some(encoder.finish()));
    } else {
        let mut vb_bytes: Vec<u8> = Vec::with_capacity(verts.len() * 4);
        for v in &verts {
            vb_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("krkr-layers-vb"),
            size: vb_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vbuf, 0, &vb_bytes);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("krkr-layers-encoder"),
        });
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("krkr-layers-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rp.set_vertex_buffer(0, vbuf.slice(..));
            for (i, bg) in draw_bgs.iter().enumerate() {
                let Some(bg) = bg else { continue; };
                if draws[i].additive {
                    rp.set_pipeline(&pipeline_add);
                } else {
                    rp.set_pipeline(&pipeline);
                }
                rp.set_bind_group(0, bg, &[]);
                let first = (i * 6) as u32;
                rp.draw(first..first + 6, 0..1);
            }
            for (j, bg) in overlay_bgs.iter().enumerate() {
                let Some(bg) = bg else { continue; };
                rp.set_pipeline(&pipeline);
                rp.set_bind_group(0, bg, &[]);
                let first = ((draws.len() + j) * 6) as u32;
                rp.draw(first..first + 6, 0..1);
            }
        }
        queue.submit(Some(encoder.finish()));
    }
    let _ = host;

    if present {
        host.present_frame(&frame);
    }
    Some(frame)
}

/// Compose the active window on the GPU and start an asynchronous readback.
/// Returns None when the tree is unsupported (caller falls back to CPU).
#[cfg(not(target_arch = "wasm32"))]
pub fn capture_window_frame_start(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
) -> Option<crate::render::wgpu_ctx::PendingReadback> {
    if !gpu_layers_enabled() {
        return None;
    }
    let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
    if ow == 0 || oh == 0 {
        return None;
    }
    let views = default_window_views(vm, win, ow, oh);
    let frame = render_window_views(vm, win, host, ow, oh, &views, 0xFF000000, false)?;
    crate::render::wgpu_ctx::readback_start(host, &frame)
}

/// Render and read back the active window's core layer tree (RGBA, alpha 255).
#[cfg(not(target_arch = "wasm32"))]
pub fn capture_window_frame(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_layers_enabled() {
        return None;
    }
    let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
    if ow == 0 || oh == 0 {
        return None;
    }
    let views = default_window_views(vm, win, ow, oh);
    capture_window_views(vm, win, host, ow, oh, &views, 0xFF000000)
}

/// Render and read back an explicit multi-root drawing plan.
#[cfg(not(target_arch = "wasm32"))]
pub fn capture_window_views(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
    ow: u32,
    oh: u32,
    views: &[GpuRootView],
    clear_color: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_layers_enabled() || ow == 0 || oh == 0 {
        return None;
    }
    let frame = render_window_views(vm, win, host, ow, oh, views, clear_color, false)?;
    let mut px = host.read_frame(&frame)?;
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some((ow, oh, px))
}

/// wasm: render and read back the active window's core layer tree (the
/// WebGPU readback awaits the browser `map_async` callback).
#[cfg(target_arch = "wasm32")]
pub async fn capture_window_frame_async(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_layers_enabled() {
        return None;
    }
    let (ow, oh) = crate::classes::layer_core::window_canvas_size(vm, win);
    if ow == 0 || oh == 0 {
        return None;
    }
    let views = default_window_views(vm, win, ow, oh);
    capture_window_views_async(vm, win, host, ow, oh, &views, 0xFF000000).await
}

/// wasm: render and read back an explicit multi-root drawing plan.
#[cfg(target_arch = "wasm32")]
pub async fn capture_window_views_async(
    vm: &Vm,
    win: ObjId,
    host: &Arc<WgpuHost>,
    ow: u32,
    oh: u32,
    views: &[GpuRootView],
    clear_color: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if !gpu_layers_enabled() || ow == 0 || oh == 0 {
        return None;
    }
    let frame = render_window_views(vm, win, host, ow, oh, views, clear_color, false)?;
    let mut px = host.read_frame_async(&frame).await?;
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Some((ow, oh, px))
}
