// GPU presentation: the frame is composited by the runtime at the active
// window's design resolution (CPU software layer compositor) and uploaded
// 1:1 to a texture. The GPU then letterboxes and scales it to the OS window
// with bilinear filtering, like the reference `TVPCompositor` +
// `iTVPRenderBackend::DrawWindowTexture` path.

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[vid];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

@group(0) @binding(0) var canvas_tex: texture_2d<f32>;
@group(0) @binding(1) var canvas_sampler: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(canvas_tex, canvas_sampler, in.uv);
    return vec4<f32>(c.rgb, 1.0);
}
