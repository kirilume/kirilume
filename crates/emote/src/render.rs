//! Pose/render-method setup helpers for the shared E-mote runtime.
//!
//! This crate only produces pose data and render meshes; actual rasterisation
//! is performed by the host through `runtime::EmoteRenderHost`.

/// Build the root render method / limit used by the artemis static pose path
/// (`emote_init_pose_frame`).
pub fn init_pose_frame(
    canvas_w: i32,
    canvas_h: i32,
    scale: f64,
    dx: f64,
    dy: f64,
    z_max: f32,
) -> ([crate::geometry::EmoteRenderMethod; 1], crate::runtime::EmoteLimit) {
    let mut root = crate::geometry::EmoteRenderMethod::default();
    root.r#type = 3;
    root.opa = 1.0;
    root.currCoordx = 0.0;
    root.currCoordy = 0.0;
    root.width = canvas_w as f32;
    root.height = canvas_h as f32;
    let mut m = crate::math::Matrix4::identity();
    m.m[0] = (2.0 * scale / canvas_w as f64) as f32;
    m.m[5] = (-2.0 * scale / canvas_h as f64) as f32;
    m.m[10] = 1.0;
    m.m[12] = (2.0 * dx / canvas_w as f64 - 1.0) as f32;
    m.m[13] = (1.0 - 2.0 * dy / canvas_h as f64) as f32;
    m.m[15] = 1.0;
    root.attachMat = m;
    let limit = crate::runtime::EmoteLimit {
        origin_x: 0.0,
        origin_y: 0.0,
        width: canvas_w as f32,
        height: canvas_h as f32,
        z_max: z_max.max(30.0),
        view_w: canvas_w as f32,
        view_h: canvas_h as f32,
    };
    ([root], limit)
}
