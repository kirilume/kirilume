//! Faithful port of the original TVP software blend functions and layer draw
//! face semantics (RenderManager.cpp / LayerBitmap.cpp / gl/blend_functor_c.h /
//! gl/blend_util_func.h).
//!
//! Pixel values handled here use the same layout as `render.rs`'s RGBA byte
//! buffers: packed as `0xAARRGGBB` with R in bits 16..23, G in 8..15, B in
//! 0..7 and A in 24..31. The original engine uses `0xAABBGGRR` internally,
//! which is the same layout with R/B exchanged; every formula below is
//! symmetric in the low/high colour bytes, so the results map one-to-one.

use std::sync::OnceLock;

// tTVPLayerType
pub const LT_BINDER: i64 = 0;
pub const LT_OPAQUE: i64 = 1;
pub const LT_ALPHA: i64 = 2;
pub const LT_ADDITIVE: i64 = 3;
pub const LT_SUBTRACTIVE: i64 = 4;
pub const LT_MULTIPLICATIVE: i64 = 5;
pub const LT_EFFECT: i64 = 6;
pub const LT_FILTER: i64 = 7;
pub const LT_DODGE: i64 = 8;
pub const LT_DARKEN: i64 = 9;
pub const LT_LIGHTEN: i64 = 10;
pub const LT_SCREEN: i64 = 11;
pub const LT_ADDALPHA: i64 = 12;
pub const LT_PS_NORMAL: i64 = 13;

// tTVPDrawFace
pub const DF_ALPHA: i64 = 0;
pub const DF_OPAQUE: i64 = 1;
pub const DF_MASK: i64 = 2;
pub const DF_PROVINCE: i64 = 3;
pub const DF_ADDALPHA: i64 = 4;
pub const DF_AUTO: i64 = 128;

// tTVPBlendOperationMode
pub const OM_OPAQUE: i64 = 1;
pub const OM_ALPHA: i64 = 2;
pub const OM_ADDITIVE: i64 = 3;
pub const OM_SUBTRACTIVE: i64 = 4;
pub const OM_MULTIPLICATIVE: i64 = 5;
pub const OM_DODGE: i64 = 8;
pub const OM_DARKEN: i64 = 9;
pub const OM_LIGHTEN: i64 = 10;
pub const OM_SCREEN: i64 = 11;
pub const OM_ADDALPHA: i64 = 12;
pub const OM_PS_NORMAL: i64 = 13;
pub const OM_AUTO: i64 = 128;

#[inline]
pub fn pack_px(p: [u8; 4]) -> u32 {
    ((p[3] as u32) << 24) | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32
}

#[inline]
pub fn unpack_px(v: u32) -> [u8; 4] {
    [
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
        ((v >> 24) & 0xff) as u8,
    ]
}

/// RGB part of a script colour (0xRRGGBB) packed in our internal layout.
#[inline]
pub fn rgb_packed(rgb: u32) -> u32 {
    rgb & 0x00ffffff
}

// ---------------------------------------------------------------------------
// Tables (TVPOpacityOnOpacityTable / TVPNegativeMulTable / TVPRecipTable256)
// ---------------------------------------------------------------------------

struct Tables {
    /// Combined `TVPOpacityOnOpacityTable` (low byte, blend ratio) and
    /// `TVPNegativeMulTable` (high byte, result alpha), like the reference
    /// `BlendTable`. Two trailing zero entries keep vector table reads safe.
    blend: Vec<u16>,
    recip: [u32; 256],
}

static TABLES: OnceLock<Tables> = OnceLock::new();

fn tables() -> &'static Tables {
    TABLES.get_or_init(|| {
        let mut blend = vec![0u16; 256 * 256 + 2];
        for a in 0..256usize {
            for b in 0..256usize {
                let addr = b * 256 + a;
                let ci = if a != 0 {
                    let at = a as f32 / 255.0;
                    let bt = b as f32 / 255.0;
                    let mut c = bt / at;
                    c /= 1.0 - bt + c;
                    let ci = (c * 255.0) as i32;
                    if ci >= 256 {
                        255
                    } else {
                        ci
                    }
                } else {
                    255
                };
                let negmul = (255 - (255 - a) * (255 - b) / 255) as u16;
                blend[addr] = (ci as u16) | (negmul << 8);
            }
        }
        let mut recip = [0u32; 256];
        recip[0] = 65536;
        for i in 1..256usize {
            recip[i] = 65536 / i as u32;
        }
        Tables { blend, recip }
    })
}

/// Pointer to the combined 16-bit blend table for the SIMD kernels.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn blend_table_ptr() -> *const u16 {
    tables().blend.as_ptr()
}

#[inline]
fn ooo(addr: usize) -> u32 {
    (tables().blend[addr] & 0xff) as u32
}

#[inline]
fn negmul(addr: usize) -> u32 {
    (tables().blend[addr] >> 8) as u32
}

#[inline]
fn recip(i: usize) -> u32 {
    tables().recip[i & 0xff]
}

// ---------------------------------------------------------------------------
// Blend methods
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BltMethod {
    Copy,
    CopyOnAlpha,
    CopyOnAddAlpha,
    Alpha,
    AlphaOnAlpha,
    AddAlpha,
    AddAlphaOnAddAlpha,
    AddAlphaOnAlpha,
    AlphaOnAddAlpha,
    Add,
    Sub,
    Mul,
    Dodge,
    Darken,
    Lighten,
    Screen,
    PsNormal,
    PsAdditive,
    PsSubtractive,
    PsMultiplicative,
    PsScreen,
    PsOverlay,
    PsHardLight,
    PsSoftLight,
    PsColorDodge,
    PsColorDodge5,
    PsColorBurn,
    PsLighten,
    PsDarken,
    PsDifference,
    PsDifference5,
    PsExclusion,
}

/// `tTJSNI_BaseLayer::GetBltMethodFromOperationModeAndDrawFace`.
pub fn method_from_operation_mode(mode: i64, draw_face: i64) -> Option<BltMethod> {
    match mode {
        13 => Some(BltMethod::PsNormal),
        14 => Some(BltMethod::PsAdditive),
        15 => Some(BltMethod::PsSubtractive),
        16 => Some(BltMethod::PsMultiplicative),
        17 => Some(BltMethod::PsScreen),
        18 => Some(BltMethod::PsOverlay),
        19 => Some(BltMethod::PsHardLight),
        20 => Some(BltMethod::PsSoftLight),
        21 => Some(BltMethod::PsColorDodge),
        22 => Some(BltMethod::PsColorDodge5),
        23 => Some(BltMethod::PsColorBurn),
        24 => Some(BltMethod::PsLighten),
        25 => Some(BltMethod::PsDarken),
        26 => Some(BltMethod::PsDifference),
        27 => Some(BltMethod::PsDifference5),
        28 => Some(BltMethod::PsExclusion),
        3 => Some(BltMethod::Add),
        4 => Some(BltMethod::Sub),
        5 => Some(BltMethod::Mul),
        8 => Some(BltMethod::Dodge),
        9 => Some(BltMethod::Darken),
        10 => Some(BltMethod::Lighten),
        11 => Some(BltMethod::Screen),
        2 => match draw_face {
            DF_ALPHA => Some(BltMethod::AlphaOnAlpha),
            DF_ADDALPHA => Some(BltMethod::AlphaOnAddAlpha),
            DF_OPAQUE => Some(BltMethod::Alpha),
            _ => None,
        },
        12 => match draw_face {
            DF_ALPHA => Some(BltMethod::AddAlphaOnAlpha),
            DF_ADDALPHA => Some(BltMethod::AddAlphaOnAddAlpha),
            DF_OPAQUE => Some(BltMethod::AddAlpha),
            _ => None,
        },
        1 => match draw_face {
            DF_ALPHA => Some(BltMethod::CopyOnAlpha),
            DF_ADDALPHA => Some(BltMethod::CopyOnAddAlpha),
            DF_OPAQUE => Some(BltMethod::Copy),
            _ => None,
        },
        _ => None,
    }
}

/// `tTJSNI_BaseLayer::BltImage` method selection for compositing a child layer
/// (`drawtype`) onto a parent of type `desttype`. Returns `(method, hda)`.
pub fn method_from_layer_types(drawtype: i64, desttype: i64) -> Option<(BltMethod, bool)> {
    let dest_alpha = is_type_using_alpha(desttype);
    let dest_add = is_type_using_add_alpha(desttype);
    let alpha_channel = dest_alpha || dest_add;
    match drawtype {
        LT_OPAQUE => Some((
            if dest_alpha {
                BltMethod::CopyOnAlpha
            } else if dest_add {
                BltMethod::CopyOnAddAlpha
            } else {
                BltMethod::Copy
            },
            false,
        )),
        LT_ALPHA => Some((
            if dest_alpha {
                BltMethod::AlphaOnAlpha
            } else if dest_add {
                BltMethod::AlphaOnAddAlpha
            } else {
                BltMethod::Alpha
            },
            false,
        )),
        LT_ADDITIVE => Some((BltMethod::Add, alpha_channel)),
        LT_SUBTRACTIVE => Some((BltMethod::Sub, alpha_channel)),
        LT_MULTIPLICATIVE => Some((BltMethod::Mul, alpha_channel)),
        LT_DODGE => Some((BltMethod::Dodge, alpha_channel)),
        LT_DARKEN => Some((BltMethod::Darken, alpha_channel)),
        LT_LIGHTEN => Some((BltMethod::Lighten, alpha_channel)),
        LT_SCREEN => Some((BltMethod::Screen, alpha_channel)),
        LT_ADDALPHA => Some((
            if dest_alpha {
                BltMethod::AddAlphaOnAlpha
            } else if dest_add {
                BltMethod::AddAlphaOnAddAlpha
            } else {
                BltMethod::AddAlpha
            },
            false,
        )),
        13 => Some((BltMethod::PsNormal, alpha_channel)),
        14 => Some((BltMethod::PsAdditive, alpha_channel)),
        15 => Some((BltMethod::PsSubtractive, alpha_channel)),
        16 => Some((BltMethod::PsMultiplicative, alpha_channel)),
        17 => Some((BltMethod::PsScreen, alpha_channel)),
        18 => Some((BltMethod::PsOverlay, alpha_channel)),
        19 => Some((BltMethod::PsHardLight, alpha_channel)),
        20 => Some((BltMethod::PsSoftLight, alpha_channel)),
        21 => Some((BltMethod::PsColorDodge, alpha_channel)),
        22 => Some((BltMethod::PsColorDodge5, alpha_channel)),
        23 => Some((BltMethod::PsColorBurn, alpha_channel)),
        24 => Some((BltMethod::PsLighten, alpha_channel)),
        25 => Some((BltMethod::PsDarken, alpha_channel)),
        26 => Some((BltMethod::PsDifference, alpha_channel)),
        27 => Some((BltMethod::PsDifference5, alpha_channel)),
        28 => Some((BltMethod::PsExclusion, alpha_channel)),
        _ => None,
    }
}

/// `iTVPBaseBitmap::Blt(x, y, ref, rect, tTVPLayerType type, opa, hda)` used by
/// `tTVPLayerManager::DrawCompleted` when compositing the primary layer (and
/// other roots) into the window draw buffer.
pub fn method_for_window(type_: i64, opa: u32, hda: bool) -> Option<(BltMethod, bool)> {
    match type_ {
        LT_OPAQUE => Some((
            if opa == 255 {
                BltMethod::Copy
            } else {
                BltMethod::CopyOnAlpha
            },
            hda,
        )),
        LT_ALPHA => Some((
            if hda {
                BltMethod::Alpha
            } else {
                BltMethod::AlphaOnAlpha
            },
            hda,
        )),
        LT_ADDITIVE => Some((BltMethod::Add, hda)),
        LT_SUBTRACTIVE => Some((BltMethod::Sub, hda)),
        LT_MULTIPLICATIVE => Some((BltMethod::Mul, hda)),
        LT_DODGE => Some((BltMethod::Dodge, hda)),
        LT_DARKEN => Some((BltMethod::Darken, hda)),
        LT_LIGHTEN => Some((BltMethod::Lighten, hda)),
        LT_SCREEN => Some((BltMethod::Screen, hda)),
        LT_ADDALPHA => Some((BltMethod::AddAlpha, hda)),
        13 => Some((BltMethod::PsNormal, hda)),
        14 => Some((BltMethod::PsAdditive, hda)),
        15 => Some((BltMethod::PsSubtractive, hda)),
        16 => Some((BltMethod::PsMultiplicative, hda)),
        17 => Some((BltMethod::PsScreen, hda)),
        18 => Some((BltMethod::PsOverlay, hda)),
        19 => Some((BltMethod::PsHardLight, hda)),
        20 => Some((BltMethod::PsSoftLight, hda)),
        21 => Some((BltMethod::PsColorDodge, hda)),
        22 => Some((BltMethod::PsColorDodge5, hda)),
        23 => Some((BltMethod::PsColorBurn, hda)),
        24 => Some((BltMethod::PsLighten, hda)),
        25 => Some((BltMethod::PsDarken, hda)),
        26 => Some((BltMethod::PsDifference, hda)),
        27 => Some((BltMethod::PsDifference5, hda)),
        28 => Some((BltMethod::PsExclusion, hda)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Layer type / draw face helpers
// ---------------------------------------------------------------------------

pub fn is_type_using_alpha(t: i64) -> bool {
    t == LT_ALPHA || (13..=28).contains(&t)
}

pub fn is_type_using_add_alpha(t: i64) -> bool {
    t == LT_ADDALPHA
}

pub fn is_type_using_alpha_channel(t: i64) -> bool {
    is_type_using_alpha(t) || is_type_using_add_alpha(t)
}

/// `tTJSNI_BaseLayer::UpdateDrawFace`.
pub fn draw_face_of(face: i64, layer_type: i64) -> i64 {
    if face == DF_AUTO {
        match layer_type {
            LT_ALPHA => DF_ALPHA,
            LT_ADDALPHA => DF_ADDALPHA,
            13..=28 => DF_ALPHA,
            _ => DF_OPAQUE,
        }
    } else {
        face
    }
}

/// `tTJSNI_BaseLayer::GetOperationModeFromType`.
pub fn operation_mode_from_type(t: i64) -> i64 {
    match t {
        LT_OPAQUE => OM_OPAQUE,
        LT_ALPHA => OM_ALPHA,
        LT_ADDITIVE => OM_ADDITIVE,
        LT_SUBTRACTIVE => OM_SUBTRACTIVE,
        LT_MULTIPLICATIVE => OM_MULTIPLICATIVE,
        LT_DODGE => OM_DODGE,
        LT_DARKEN => OM_DARKEN,
        LT_LIGHTEN => OM_LIGHTEN,
        LT_SCREEN => OM_SCREEN,
        LT_ADDALPHA => OM_ADDALPHA,
        OM_PS_NORMAL..=28 => t,
        _ => OM_OPAQUE,
    }
}

// ---------------------------------------------------------------------------
// Low-level packed blend primitives (verbatim ports)
// ---------------------------------------------------------------------------

#[inline]
fn sat_add(a: u32, b: u32) -> u32 {
    let mut tmp = ((a & b).wrapping_add(((a ^ b) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    a.wrapping_add(b).wrapping_sub(tmp) | tmp
}

#[inline]
fn mul_color(color: u32, fac: u32) -> u32 {
    ((((color & 0x00ff00).wrapping_mul(fac)) & 0x00ff0000)
        .wrapping_add((color & 0xff00ff).wrapping_mul(fac) & 0xff00ff00))
        >> 8
}

#[inline]
fn alpha_to_additive_alpha(s: u32) -> u32 {
    let alpha = s >> 24;
    mul_color(s, alpha) | (s & 0xff000000)
}

#[inline]
fn scale_packed(s: u32, opa: u32) -> u32 {
    (((s & 0xff00ff).wrapping_mul(opa) >> 8) & 0xff00ff)
        .wrapping_add(((s >> 8) & 0xff00ff).wrapping_mul(opa) & 0xff00ff00)
}

#[inline]
fn scale_color(s: u32, opa: u32) -> u32 {
    (((s & 0x00ff00).wrapping_mul(opa) >> 8) & 0x00ff00)
        .wrapping_add(((s & 0xff00ff).wrapping_mul(opa) >> 8) & 0xff00ff)
}

#[inline]
fn alpha_blend(d: u32, s: u32, a: u32) -> u32 {
    let d1 = d & 0xff00ff;
    let d1 = d1
        .wrapping_add((s & 0xff00ff).wrapping_sub(d1).wrapping_mul(a) >> 8)
        & 0xff00ff;
    let dg = d & 0xff00;
    let sg = s & 0xff00;
    d1.wrapping_add(dg.wrapping_add(sg.wrapping_sub(dg).wrapping_mul(a) >> 8) & 0xff00)
}

#[inline]
fn const_alpha_blend(d: u32, s: u32, opa: u32) -> u32 {
    let mut d1 = d & 0xff00ff;
    d1 = d1
        .wrapping_add((s & 0xff00ff).wrapping_sub(d1).wrapping_mul(opa) >> 8)
        & 0xff00ff;
    let dg = d & 0xff00;
    let sg = s & 0xff00;
    d1 | (dg.wrapping_add(sg.wrapping_sub(dg).wrapping_mul(opa) >> 8) & 0xff00)
}

#[inline]
fn const_alpha_blend_d(d: u32, s: u32, opa: u32) -> u32 {
    let addr = ((opa << 8) + (d >> 24)) as usize;
    let alpha = ooo(addr);
    let destalpha = negmul(addr);
    let mut d1 = d & 0xff00ff;
    d1 = d1
        .wrapping_add((s & 0xff00ff).wrapping_sub(d1).wrapping_mul(alpha) >> 8)
        & 0xff00ff;
    let dg = d & 0xff00;
    let sg = s & 0xff00;
    d1.wrapping_add(dg.wrapping_add(sg.wrapping_sub(dg).wrapping_mul(alpha) >> 8) & 0xff00)
        .wrapping_add(destalpha << 24)
}

#[inline]
fn premulalpha_blend_a_a(d: u32, s: u32) -> u32 {
    let mut da = d >> 24;
    let sa = s >> 24;
    da = da.wrapping_add(sa).wrapping_sub((da * sa) >> 8);
    da = da.wrapping_sub(da >> 8);
    let inv = sa ^ 0xff;
    let rgb = sat_add(
        (((d & 0xff00ff).wrapping_mul(inv) >> 8) & 0xff00ff)
            .wrapping_add(((d & 0xff00).wrapping_mul(inv) >> 8) & 0xff00),
        s & 0xffffff,
    );
    (da << 24).wrapping_add(rgb)
}

#[inline]
fn premulalpha_blend_n_a(d: u32, s: u32) -> u32 {
    let sopa = (!s) >> 24;
    sat_add(
        (((d & 0xff00ff).wrapping_mul(sopa) >> 8) & 0xff00ff)
            .wrapping_add(((d & 0xff00).wrapping_mul(sopa) >> 8) & 0xff00),
        s,
    )
}

#[inline]
fn premulalpha_blend_a_d_o(d: u32, s: u32, opa: u32) -> u32 {
    let s = (s & 0xffffff) | ((((s >> 24).wrapping_mul(opa)) >> 8) << 24);
    premulalpha_blend_a_a(d, alpha_to_additive_alpha(s))
}

#[inline]
fn alpha_blend_a(d: u32, s: u32) -> u32 {
    premulalpha_blend_a_a(d, alpha_to_additive_alpha(s))
}

#[inline]
fn premulalpha_blend_a_ca(d: u32, sopa: u32, sopa_inv: u32, src: u32) -> u32 {
    let mut dopa = d >> 24;
    dopa = dopa.wrapping_add(sopa).wrapping_sub((dopa * sopa) >> 8);
    dopa = dopa.wrapping_sub(dopa >> 8);
    let rgb = sat_add(
        (((d & 0xff00ff).wrapping_mul(sopa_inv) >> 8) & 0xff00ff)
            .wrapping_add(((d & 0xff00).wrapping_mul(sopa_inv) >> 8) & 0xff00),
        src,
    );
    (dopa << 24).wrapping_add(rgb)
}

#[inline]
fn const_alpha_blend_a(d: u32, s: u32, opa: u32) -> u32 {
    premulalpha_blend_a_a(d, (s & 0xffffff) | (opa << 24))
}

// --- Add / Sub / Mul / Dodge / Darken / Lighten / Screen --------------------

#[inline]
fn sub_blend_functor(d: u32, s: u32) -> u32 {
    let mut tmp = ((s & d).wrapping_add(((s ^ d) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    s.wrapping_add(d).wrapping_sub(tmp) & tmp
}

#[inline]
fn mul_blend_functor(d: u32, s: u32) -> u32 {
    let mut tmp = (d & 0xff).wrapping_mul(s & 0xff) & 0xff00;
    tmp |= ((d & 0xff00) >> 8).wrapping_mul(s & 0xff00) & 0xff0000;
    tmp |= ((d & 0xff0000) >> 16).wrapping_mul(s & 0xff0000) & 0xff000000;
    (tmp >> 8) | (d & 0xff000000)
}

#[inline]
fn color_dodge_blend_functor(d: u32, s: u32) -> u32 {
    let tmp2 = !s;
    let mut tmp = (d & 0xff).wrapping_mul(recip((tmp2 & 0xff) as usize)) >> 8;
    let mut tmp3 = (tmp | (((!(tmp.wrapping_sub(0x100))) as i32) >> 31) as u32) & 0xff;
    tmp = ((d & 0xff00) >> 8).wrapping_mul(recip(((tmp2 & 0xff00) >> 8) as usize));
    tmp3 |= (tmp | (((!(tmp.wrapping_sub(0x10000))) as i32) >> 31) as u32) & 0xff00;
    tmp = ((d & 0xff0000) >> 16).wrapping_mul(recip(((tmp2 & 0xff0000) >> 16) as usize));
    tmp3 |= ((tmp | (((!(tmp.wrapping_sub(0x10000))) as i32) >> 31) as u32) & 0xff00) << 8;
    tmp3
}

#[inline]
fn darken_blend_functor(d: u32, s: u32) -> u32 {
    let m_src = !s;
    let mut tmp = ((m_src & d).wrapping_add(((m_src ^ d) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    d ^ ((d ^ s) & tmp)
}

#[inline]
fn darken_blend_func(d: u32, s: u32, a: u32) -> u32 {
    let m_src = !s;
    let mut tmp = ((m_src & d).wrapping_add(((m_src ^ d) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    tmp = d ^ ((d ^ s) & tmp);
    let d1 = d & 0xff00ff;
    let d1 = d1
        .wrapping_add((tmp & 0xff00ff).wrapping_sub(d1).wrapping_mul(a) >> 8)
        & 0xff00ff;
    let md = d & 0xff00;
    let tm = tmp & 0xff00;
    d1.wrapping_add(md.wrapping_add(tm.wrapping_sub(md).wrapping_mul(a) >> 8) & 0xff00)
}

#[inline]
fn lighten_blend_functor(d: u32, s: u32) -> u32 {
    let m_dest = !d;
    let mut tmp = ((s & m_dest).wrapping_add(((s ^ m_dest) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    d ^ ((d ^ s) & tmp)
}

#[inline]
fn lighten_blend_func(d: u32, s: u32, a: u32) -> u32 {
    let m_dest = !d;
    let mut tmp = ((s & m_dest).wrapping_add(((s ^ m_dest) >> 1) & 0x7f7f7f7f)) & 0x80808080;
    tmp = (tmp << 1).wrapping_sub(tmp >> 7);
    tmp = d ^ ((d ^ s) & tmp);
    let d1 = d & 0xff00ff;
    let d1 = d1
        .wrapping_add((tmp & 0xff00ff).wrapping_sub(d1).wrapping_mul(a) >> 8)
        & 0xff00ff;
    let md = d & 0xff00;
    let tm = tmp & 0xff00;
    d1.wrapping_add(md.wrapping_add(tm.wrapping_sub(md).wrapping_mul(a) >> 8) & 0xff00)
}

#[inline]
fn screen_blend_functor(d: u32, s: u32) -> u32 {
    let s = !s;
    let d = !d;
    let mut tmp = (d & 0xff).wrapping_mul(s & 0xff) & 0xff00;
    tmp |= ((d & 0xff00) >> 8).wrapping_mul(s & 0xff00) & 0xff0000;
    tmp |= ((d & 0xff0000) >> 16).wrapping_mul(s & 0xff0000) & 0xff000000;
    tmp >>= 8;
    !tmp
}

#[inline]
fn screen_blend_hda_o(d: u32, s: u32, a: u32) -> u32 {
    let d = !d;
    let s = !scale_color(s, a);
    let mut tmp = (d & 0xff).wrapping_mul(s & 0xff) & 0xff00;
    tmp |= ((d & 0xff00) >> 8).wrapping_mul(s & 0xff00) & 0xff0000;
    tmp |= ((d & 0xff0000) >> 16).wrapping_mul(s & 0xff0000) & 0xff000000;
    tmp >>= 8;
    !tmp & 0x00ffffff
}

// --- Photoshop-style blends -------------------------------------------------

#[inline]
fn ps_alpha_blend(d: u32, s: u32, a: u32) -> u32 {
    let d1 = d & 0x00ff00ff;
    let d2 = d & 0x0000ff00;
    let s1 = s & 0x00ff00ff;
    let s2 = s & 0x0000ff00;
    (((s1.wrapping_sub(d1).wrapping_mul(a) >> 8).wrapping_add(d1)) & 0x00ff00ff)
        | (((s2.wrapping_sub(d2).wrapping_mul(a) >> 8).wrapping_add(d2)) & 0x0000ff00)
}

#[inline]
fn ps_add_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut n = (((d & s) << 1).wrapping_add((d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    let s = d.wrapping_add(s).wrapping_sub(n) | n;
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_sub_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = !s;
    let mut n = (((!d & s) << 1).wrapping_add((!d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    let s = (d | n).wrapping_sub(s | n);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_mul_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = (((((d >> 16) & 0xff).wrapping_mul(s & 0x00ff0000)) & 0xff000000)
        | ((((d >> 8) & 0xff).wrapping_mul(s & 0x0000ff00)) & 0x00ff0000)
        | (((d & 0xff).wrapping_mul(s & 0x000000ff))))
        >> 8;
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_screen_blend(d: u32, s: u32, a: u32) -> u32 {
    let sd1 = (((((d >> 16) & 0xff).wrapping_mul(s & 0x00ff0000)) & 0xff000000)
        | (((d & 0xff).wrapping_mul(s & 0x000000ff)))) >> 8;
    let sd2 = (((((d >> 8) & 0xff).wrapping_mul(s & 0x0000ff00)) & 0x00ff0000)) >> 8;
    ((((s & 0x00ff00ff).wrapping_sub(sd1).wrapping_mul(a) >> 8).wrapping_add(d & 0x00ff00ff))
        & 0x00ff00ff)
        | ((((s & 0x0000ff00).wrapping_sub(sd2).wrapping_mul(a) >> 8)
            .wrapping_add(d & 0x0000ff00))
            & 0x0000ff00)
}

#[inline]
fn ps_soft_light_px(d: u32, s: u32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = ((d >> shift) & 0xff) as f64;
        let sv = ((s >> shift) & 0xff) as f64;
        let v = if sv >= 128.0 {
            (dv / 255.0).powf(128.0 / sv) * 255.0
        } else {
            (dv / 255.0).powf((1.0 - sv / 255.0) / 0.5) * 255.0
        };
        out |= (v as u32 & 0xff) << shift;
    }
    out
}

#[inline]
fn ps_color_dodge_px_table(d: u32, s: u32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = (d >> shift) & 0xff;
        let sv = (s >> shift) & 0xff;
        let v = if (255 - sv) <= dv {
            255
        } else {
            (dv * 255) / (255 - sv)
        };
        out |= (v & 0xff) << shift;
    }
    out
}

#[inline]
fn ps_color_burn_px_table(d: u32, s: u32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = (d >> shift) & 0xff;
        let sv = (s >> shift) & 0xff;
        let v = if sv <= (255 - dv) {
            0
        } else {
            255 - ((255 - dv) * 255) / sv
        };
        out |= (v & 0xff) << shift;
    }
    out
}

#[inline]
fn ps_soft_light_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = ps_soft_light_px(d, s);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_color_dodge_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = ps_color_dodge_px_table(d, s);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_color_burn_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = ps_color_burn_px_table(d, s);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_overlay_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = (d >> shift) & 0xff;
        let sv = (s >> shift) & 0xff;
        let v = if dv < 128 {
            (sv * dv * 2) / 255
        } else {
            (((sv + dv) * 2).wrapping_sub((sv * dv * 2) / 255)).wrapping_sub(255)
        };
        out |= (v & 0xff) << shift;
    }
    ps_alpha_blend(d, out, a)
}

#[inline]
fn ps_hard_light_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = (d >> shift) & 0xff;
        let sv = (s >> shift) & 0xff;
        let v = if sv < 128 {
            (sv * dv * 2) / 255
        } else {
            (((sv + dv) * 2).wrapping_sub((sv * dv * 2) / 255)).wrapping_sub(255)
        };
        out |= (v & 0xff) << shift;
    }
    ps_alpha_blend(d, out, a)
}

#[inline]
fn ps_color_dodge5_blend(d: u32, s: u32, a: u32) -> u32 {
    // s is faded by `a` first, then the PS5-compatible color dodge table.
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let dv = (d >> shift) & 0xff;
        let sv = (((s >> shift) & 0xff) * a) >> 8;
        let v = if (255 - sv) <= dv {
            255
        } else {
            (dv * 255) / (255 - sv)
        };
        out |= (v & 0xff) << shift;
    }
    out
}

#[inline]
fn ps_lighten_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut n = (((!d & s) << 1).wrapping_add((!d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    let s = (s & n) | (d & !n);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_darken_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut n = (((!d & s) << 1).wrapping_add((!d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    let s = (d & n) | (s & !n);
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_diff_blend(d: u32, s: u32, a: u32) -> u32 {
    let mut n = (((!d & s) << 1).wrapping_add((!d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    let s = ((s & n).wrapping_sub(d & n)) | ((d & !n).wrapping_sub(s & !n));
    ps_alpha_blend(d, s, a)
}

#[inline]
fn ps_diff5_blend(d: u32, s: u32, a: u32) -> u32 {
    let s = (((s & 0x00ff00ff).wrapping_mul(a) >> 8) & 0x00ff00ff)
        | (((s & 0x0000ff00).wrapping_mul(a) >> 8) & 0x0000ff00);
    let mut n = (((!d & s) << 1).wrapping_add((!d ^ s) & 0x00fefefe)) & 0x01010100;
    n = ((n >> 8).wrapping_add(0x007f7f7f)) ^ 0x007f7f7f;
    ((s & n).wrapping_sub(d & n)) | ((d & !n).wrapping_sub(s & !n))
}

#[inline]
fn ps_exclusion_blend(d: u32, s: u32, a: u32) -> u32 {
    let sd1 = ((((d >> 16) & 0xff).wrapping_mul((s & 0x00ff0000) >> 7)) & 0x01ff0000)
        | (((d & 0xff).wrapping_mul(s & 0x000000ff)) >> 7);
    let sd2 = (((((d >> 8) & 0xff).wrapping_mul(s & 0x0000ff00)) & 0x00ff8000)) >> 7;
    ((((s & 0x00ff00ff).wrapping_sub(sd1).wrapping_mul(a) >> 8).wrapping_add(d & 0x00ff00ff))
        & 0x00ff00ff)
        | ((((s & 0x0000ff00).wrapping_sub(sd2).wrapping_mul(a) >> 8)
            .wrapping_add(d & 0x0000ff00))
            & 0x0000ff00)
}

// ---------------------------------------------------------------------------
// Per-pixel method application (tTVPRenderMethod_* PartialFill equivalents)
// ---------------------------------------------------------------------------

/// Apply `method` to one packed destination pixel with the given source pixel,
/// opacity and HDA flag. Matches the software render-method cache behaviour
/// (including the `opa == 255` specialisations of `tTVPRenderMethod_BltAndOpa`).
#[inline]
pub fn apply_pixel(d: u32, s: u32, method: BltMethod, opacity: u32, hda: bool) -> u32 {
    let opa = opacity.min(255);
    if opa == 0 {
        return d;
    }
    let full = opa == 255;
    match method {
        BltMethod::Copy => {
            if full {
                if hda {
                    (d & 0xff000000) | (s & 0x00ffffff)
                } else {
                    s
                }
            } else {
                const_alpha_blend(d, s, opa)
            }
        }
        BltMethod::CopyOnAlpha => {
            if full {
                if hda {
                    (d & 0xff000000) | (s & 0x00ffffff)
                } else {
                    0xff000000 | s
                }
            } else {
                const_alpha_blend_d(d, s, opa)
            }
        }
        BltMethod::CopyOnAddAlpha => {
            if full {
                if hda {
                    // Info[bmCopyOnAddAlpha].HDA is null: Blt returns false.
                    d
                } else {
                    0xff000000 | s
                }
            } else {
                const_alpha_blend_a(d, s, opa)
            }
        }
        BltMethod::Alpha => {
            let a = if full {
                s >> 24
            } else {
                ((s >> 24).wrapping_mul(opa)) >> 8
            };
            (alpha_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::AlphaOnAlpha => {
            let addr = if full {
                (((s >> 24) << 8) + (d >> 24)) as usize
            } else {
                ((((s >> 24).wrapping_mul(opa)) & 0xff00) + (d >> 24)) as usize
            };
            let sopa = ooo(addr);
            let destalpha = negmul(addr);
            (alpha_blend(d, s, sopa) & 0x00ffffff) | (destalpha << 24)
        }
        BltMethod::AddAlpha => {
            let v = if full {
                premulalpha_blend_n_a(d, s)
            } else {
                premulalpha_blend_n_a(d, scale_packed(s, opa))
            };
            (v & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::AddAlphaOnAddAlpha => {
            if full {
                premulalpha_blend_a_a(d, s)
            } else {
                premulalpha_blend_a_a(d, scale_packed(s, opa))
            }
        }
        BltMethod::AddAlphaOnAlpha => {
            // Not implemented in the original render manager: Blt returns false.
            d
        }
        BltMethod::AlphaOnAddAlpha => {
            if full {
                alpha_blend_a(d, s)
            } else {
                premulalpha_blend_a_d_o(d, s, opa)
            }
        }
        BltMethod::Add => {
            let src = if full { s } else { scale_color(s, opa) };
            (sat_add(d, src) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Sub => {
            let src = if full {
                s
            } else {
                let t = !s;
                !scale_color(t, opa)
            };
            (sub_blend_functor(d, src) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Mul => {
            let src = if full {
                s
            } else {
                let t = !s;
                !scale_color(t, opa)
            };
            (mul_blend_functor(d, src) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Dodge => {
            let src = if full { s } else { scale_color(s, opa) };
            (color_dodge_blend_functor(d, src) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Darken => {
            let v = if full {
                darken_blend_functor(d, s)
            } else {
                darken_blend_func(d, s, opa)
            };
            (v & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Lighten => {
            let v = if full {
                lighten_blend_functor(d, s)
            } else {
                lighten_blend_func(d, s, opa)
            };
            (v & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::Screen => {
            let v = if full {
                screen_blend_functor(d, s)
            } else {
                screen_blend_hda_o(d, s, opa)
            };
            (v & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsNormal => {
            let a = if full {
                s >> 24
            } else {
                ((s >> 24).wrapping_mul(opa)) >> 8
            };
            (ps_alpha_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsAdditive => {
            let a = ps_a(s, opa, full);
            (ps_add_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsSubtractive => {
            let a = ps_a(s, opa, full);
            (ps_sub_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsMultiplicative => {
            let a = ps_a(s, opa, full);
            (ps_mul_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsScreen => {
            let a = ps_a(s, opa, full);
            (ps_screen_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsOverlay => {
            let a = ps_a(s, opa, full);
            (ps_overlay_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsHardLight => {
            let a = ps_a(s, opa, full);
            (ps_hard_light_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsSoftLight => {
            let a = ps_a(s, opa, full);
            (ps_soft_light_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsColorDodge => {
            let a = ps_a(s, opa, full);
            (ps_color_dodge_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsColorDodge5 => {
            let a = ps_a(s, opa, full);
            (ps_color_dodge5_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsColorBurn => {
            let a = ps_a(s, opa, full);
            (ps_color_burn_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsLighten => {
            let a = ps_a(s, opa, full);
            (ps_lighten_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsDarken => {
            let a = ps_a(s, opa, full);
            (ps_darken_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsDifference => {
            let a = ps_a(s, opa, full);
            (ps_diff_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsDifference5 => {
            let a = ps_a(s, opa, full);
            (ps_diff5_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
        BltMethod::PsExclusion => {
            let a = ps_a(s, opa, full);
            (ps_exclusion_blend(d, s, a) & 0x00ffffff) | (d & 0xff000000)
        }
    }
}

#[inline]
fn ps_a(s: u32, opa: u32, full: bool) -> u32 {
    if full {
        s >> 24
    } else {
        ((s >> 24).wrapping_mul(opa)) >> 8
    }
}

/// Swap the R and B bytes of a packed pixel (`0xAARRGGBB` <-> raw LE word).
#[inline]
fn swap_rb(x: u32) -> u32 {
    (x & 0xff00ff00) | ((x & 0xff) << 16) | ((x >> 16) & 0xff)
}

/// Apply one blend step on raw little-endian RGBA words. Every formula used by
/// [`apply_pixel`] treats the byte-0/byte-2 channel pair symmetrically, so the
/// packed formula can operate directly on raw pixel words.
#[inline]
fn scalar_apply_raw(d: u32, s: u32, method: BltMethod, opacity: u32, hda: bool) -> u32 {
    apply_pixel(d, s, method, opacity, hda)
}

/// Map a blend method + opacity/HDA state to the SIMD kernel table slot, or
/// `None` when the method has no SIMD kernel (or is a no-op/handled by memcpy).
pub(crate) fn kernel_op_for(
    method: BltMethod,
    full: bool,
    hda: bool,
) -> Option<crate::render::simd::KernelOp> {
    use crate::render::simd::KernelOp as O;
    Some(match method {
        BltMethod::Copy => {
            if full {
                if hda {
                    O::CopyColor
                } else {
                    return None;
                }
            } else {
                O::ConstAlpha
            }
        }
        BltMethod::CopyOnAlpha => {
            if full {
                if hda {
                    O::CopyColor
                } else {
                    O::CopyOpaque
                }
            } else {
                O::TableConst
            }
        }
        BltMethod::CopyOnAddAlpha => {
            if full {
                if hda {
                    return None;
                }
                O::CopyOpaque
            } else {
                O::ConstAlphaA
            }
        }
        BltMethod::Alpha | BltMethod::PsNormal => {
            if full {
                O::AlphaFull
            } else {
                O::AlphaOpa
            }
        }
        BltMethod::AlphaOnAlpha => {
            if full {
                O::TableSrc
            } else {
                O::TableSrcOpa
            }
        }
        BltMethod::AddAlpha => {
            if full {
                O::AdditiveAlphaFull
            } else {
                O::AdditiveAlphaOpa
            }
        }
        BltMethod::AddAlphaOnAddAlpha => {
            if full {
                O::AdditiveAlphaAFull
            } else {
                O::AdditiveAlphaAOpa
            }
        }
        BltMethod::AlphaOnAddAlpha => {
            if full {
                O::AlphaPremulFull
            } else {
                O::AlphaPremulOpa
            }
        }
        BltMethod::Add => {
            if full {
                O::AddFull
            } else {
                O::AddOpa
            }
        }
        BltMethod::Sub => {
            if full {
                O::SubFull
            } else {
                O::SubOpa
            }
        }
        BltMethod::Mul => {
            if full {
                O::MulFull
            } else {
                O::MulOpa
            }
        }
        BltMethod::Screen => {
            if full {
                O::ScreenFull
            } else {
                O::ScreenOpa
            }
        }
        BltMethod::Darken => {
            if full {
                O::DarkenFull
            } else {
                O::DarkenOpa
            }
        }
        BltMethod::Lighten => {
            if full {
                O::LightenFull
            } else {
                O::LightenOpa
            }
        }
        _ => return None,
    })
}

/// Blend `len` raw pixel words from `src` onto `dst` with `method`.
///
/// On SIMD-capable targets the complete vector groups are processed by the
/// selected AVX2/NEON row kernel and the remaining pixels by the scalar
/// formula; otherwise the whole row uses the scalar formula. Must only be
/// called from inside the caller's unsafe block; pointers need not be 4-byte
/// aligned for vector loads, scalar accesses use unaligned operations.
pub(crate) unsafe fn blend_row_raw(
    dst: *mut u32,
    src: *const u32,
    len: usize,
    method: BltMethod,
    opacity: u32,
    hda: bool,
) {
    let op = opacity.min(255);
    if len == 0 || op == 0 || method == BltMethod::AddAlphaOnAlpha {
        return;
    }
    if op == 255 && !hda && method == BltMethod::Copy {
        std::ptr::copy_nonoverlapping(src, dst, len);
        return;
    }
    if op == 255 && hda && method == BltMethod::CopyOnAddAlpha {
        return;
    }
    if let (Some(k), Some(op_id)) = (
        crate::render::simd::kernels(),
        kernel_op_for(method, op == 255, hda),
    ) {
        let lanes = k.lanes;
        let vec_len = len & !(lanes - 1);
        if vec_len > 0 {
            (k.row[op_id as usize])(dst, src, vec_len, op);
        }
        for i in vec_len..len {
            let d = std::ptr::read_unaligned(dst.add(i));
            let s = std::ptr::read_unaligned(src.add(i));
            std::ptr::write_unaligned(dst.add(i), scalar_apply_raw(d, s, method, op, hda));
        }
    } else {
        for i in 0..len {
            let d = std::ptr::read_unaligned(dst.add(i));
            let s = std::ptr::read_unaligned(src.add(i));
            std::ptr::write_unaligned(dst.add(i), scalar_apply_raw(d, s, method, op, hda));
        }
    }
}

/// Blit a source rectangle into the destination buffer.
#[allow(clippy::too_many_arguments)]
pub fn blt_rect(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    clip: Option<(i64, i64, i64, i64)>,
    dx: i64,
    dy: i64,
    src: &[u8],
    sw: usize,
    sh: usize,
    sx: i64,
    sy: i64,
    rw: i64,
    rh: i64,
    method: BltMethod,
    opacity: u32,
    hda: bool,
) {
    if opacity == 0 || rw <= 0 || rh <= 0 || sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = clip.unwrap_or((0, 0, dw as i64, dh as i64));
    let op = opacity.min(255);
    // Intersect the destination rect with the clip rect, canvas and source
    // image bounds once, then run tight row loops (the old per-pixel bounds
    // checks dominated software compositing).
    let mut x0 = dx.max(cx0).max(0);
    let mut x1 = (dx + rw).min(cx1).min(dw as i64);
    let mut y0 = dy.max(cy0).max(0);
    let mut y1 = (dy + rh).min(cy1).min(dh as i64);
    x0 = x0.max(dx - sx);
    x1 = x1.min(dx - sx + sw as i64);
    y0 = y0.max(dy - sy);
    y1 = y1.min(dy - sy + sh as i64);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let count = (x1 - x0) as usize;
    let rows = (y1 - y0) as usize;
    let sx0 = (sx + (x0 - dx)) as usize;
    let sy0 = (sy + (y0 - dy)) as usize;
    let dx0 = x0 as usize;
    let dy0 = y0 as usize;
    let stride_s = sw * 4;
    let stride_d = dw * 4;

    if src.len() < sw.saturating_mul(sh).saturating_mul(4)
        || dst.len() < dw.saturating_mul(dh).saturating_mul(4)
    {
        // Truncated buffer fallback: keep per-pixel bounds checks.
        for row in 0..rows {
            let si = (sy0 + row) * stride_s + sx0 * 4;
            let di = (dy0 + row) * stride_d + dx0 * 4;
            for col in 0..count {
                let si2 = si + col * 4;
                let di2 = di + col * 4;
                if si2 + 4 > src.len() || di2 + 4 > dst.len() {
                    continue;
                }
                let s = pack_px([src[si2], src[si2 + 1], src[si2 + 2], src[si2 + 3]]);
                let d = pack_px([dst[di2], dst[di2 + 1], dst[di2 + 2], dst[di2 + 3]]);
                let o = unpack_px(apply_pixel(d, s, method, op, hda));
                dst[di2..di2 + 4].copy_from_slice(&o);
            }
        }
        return;
    }

    let src_base = src.as_ptr();
    let dst_base = dst.as_mut_ptr();
    for row in 0..rows {
        let si = (sy0 + row) * stride_s + sx0 * 4;
        let di = (dy0 + row) * stride_d + dx0 * 4;
        unsafe {
            let sp = src_base.add(si) as *const u32;
            let dp = dst_base.add(di) as *mut u32;
            blend_row_raw(dp, sp, count, method, op, hda);
        }
    }
}

/// Blit a full source image at (dx, dy).
#[allow(clippy::too_many_arguments)]
pub fn blt_image(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    dx: i64,
    dy: i64,
    clip: Option<(i64, i64, i64, i64)>,
    src: &[u8],
    sw: usize,
    sh: usize,
    method: BltMethod,
    opacity: u32,
    hda: bool,
) {
    blt_rect(
        dst,
        dw,
        dh,
        clip,
        dx,
        dy,
        src,
        sw,
        sh,
        0,
        0,
        sw as i64,
        sh as i64,
        method,
        opacity,
        hda,
    );
}

// ---------------------------------------------------------------------------
// Fill operations (FillRect / ColorRect)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn fill_pixels(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    mut f: impl FnMut(u32) -> u32,
) {
    let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
    let cx0 = c0.max(0);
    let cy0 = c1.max(0);
    let cx1 = c2.min(w);
    let cy1 = c3.min(h);
    let x0 = x.max(cx0);
    let y0 = y.max(cy0);
    let x1 = (x + rw).min(cx1);
    let y1 = (y + rh).min(cy1);
    if x0 >= x1 || y0 >= y1 || w <= 0 || h <= 0 {
        return;
    }
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = ((py * w + pxx) * 4) as usize;
            if i + 4 > px.len() {
                continue;
            }
            let d = pack_px([px[i], px[i + 1], px[i + 2], px[i + 3]]);
            let o = unpack_px(f(d));
            px[i] = o[0];
            px[i + 1] = o[1];
            px[i + 2] = o[2];
            px[i + 3] = o[3];
        }
    }
}

/// Convert packed `0xRRGGBB` colour to raw little-endian word layout
/// (`R` in byte 0, `B` in byte 2), matching the pixel buffers.
#[inline]
fn swap_rb24(color: u32) -> u32 {
    let c = color & 0x00ffffff;
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

/// Clip a fill rectangle to `clip` and the buffer bounds.
fn fill_bounds(
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
) -> Option<(usize, usize, usize, usize)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
    let x0 = x.max(c0.max(0));
    let y0 = y.max(c1.max(0));
    let x1 = (x + rw).min(c2.min(w));
    let y1 = (y + rh).min(c3.min(h));
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    Some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
}

/// Whether `px` covers the destination region (no per-pixel checks needed).
fn fill_buffer_ok(px: &[u8], w: usize, x1: usize, y1: usize) -> bool {
    match y1
        .checked_sub(1)
        .and_then(|y| y.checked_mul(w))
        .and_then(|v| v.checked_add(x1))
        .and_then(|v| v.checked_mul(4))
    {
        Some(n) => px.len() >= n,
        None => false,
    }
}

/// Transform one pixel through the packed-layout scalar formula.
#[inline]
unsafe fn apply_packed_at(ptr: *mut u8, i: usize, f: impl FnOnce(u32) -> u32) {
    let mut b = [0u8; 4];
    std::ptr::copy_nonoverlapping(ptr.add(i), b.as_mut_ptr(), 4);
    let d = pack_px(b);
    let o = unpack_px(f(d));
    std::ptr::copy_nonoverlapping(o.as_ptr(), ptr.add(i), 4);
}

/// Raw fill (FillARGB): writes all channels.
#[allow(clippy::too_many_arguments)]
pub fn fill_raw(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    argb: u32,
) {
    // argb uses our packed layout (0xAARRGGBB with R high).
    let bytes = unpack_px(argb);
    let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) else {
        return;
    };
    if let Some(k) = crate::render::simd::kernels() {
        let dw = w as usize;
        if fill_buffer_ok(px, dw, x1, y1) {
            let count = x1 - x0;
            let lanes = k.lanes;
            let vec_count = count & !(lanes - 1);
            let value_raw = swap_rb(argb);
            let base = px.as_mut_ptr();
            for py in y0..y1 {
                let row = (py * dw + x0) * 4;
                if vec_count > 0 {
                    unsafe {
                        (k.fill_argb)(base.add(row) as *mut u32, vec_count, value_raw);
                    }
                }
                for col in vec_count..count {
                    unsafe {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(row + col * 4), 4);
                    }
                }
            }
            return;
        }
    }
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = (py * w as usize + pxx) * 4;
            if i + 4 <= px.len() {
                px[i..i + 4].copy_from_slice(&bytes);
            }
        }
    }
}

/// `iTVPBaseBitmap::FillColor`: fill RGB with constant opacity, preserving
/// destination alpha (`ColorRect` on dfOpaque).
#[allow(clippy::too_many_arguments)]
pub fn fill_color(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    color_rgb: u32,
    opacity: i64,
) {
    if opacity == 0 {
        return;
    }
    let opa = opacity.clamp(0, 255) as u32;
    let color = color_rgb & 0x00ffffff;
    let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) else {
        return;
    };
    if let Some(k) = crate::render::simd::kernels() {
        let dw = w as usize;
        if fill_buffer_ok(px, dw, x1, y1) {
            let count = x1 - x0;
            let lanes = k.lanes;
            let vec_count = count & !(lanes - 1);
            if vec_count > 0 {
                let color_raw = swap_rb24(color);
                let base = px.as_mut_ptr();
                let inv = 255 - opa;
                let c1 = (color & 0xff00ff) * opa;
                let cm = (color & 0xff00) * opa;
                for py in y0..y1 {
                    let row = (py * dw + x0) * 4;
                    unsafe {
                        let rp = base.add(row) as *mut u32;
                        if opa == 255 {
                            (k.fill_color)(rp, vec_count, color_raw);
                        } else {
                            (k.const_color_alpha_blend)(rp, vec_count, color_raw, opa);
                        }
                    }
                    for col in vec_count..count {
                        unsafe {
                            apply_packed_at(base, row + col * 4, |d| {
                                if opa == 255 {
                                    (d & 0xff000000) | color
                                } else {
                                    (d & 0xff000000)
                                        .wrapping_add(
                                            (((d & 0xff00ff) * inv).wrapping_add(c1) >> 8)
                                                & 0xff00ff,
                                        )
                                        .wrapping_add(
                                            (((d & 0xff00) * inv).wrapping_add(cm) >> 8) & 0xff00,
                                        )
                                }
                            });
                        }
                    }
                }
                return;
            }
        }
    }
    if opa == 255 {
        fill_pixels(px, w, h, clip, x, y, rw, rh, |d| {
            (d & 0xff000000) | color
        });
    } else {
        let inv = 255 - opa;
        let c1 = (color & 0xff00ff) * opa;
        let cm = (color & 0xff00) * opa;
        fill_pixels(px, w, h, clip, x, y, rw, rh, |d| {
            (d & 0xff000000)
                .wrapping_add((((d & 0xff00ff) * inv).wrapping_add(c1) >> 8) & 0xff00ff)
                .wrapping_add((((d & 0xff00) * inv).wrapping_add(cm) >> 8) & 0xff00)
        });
    }
}

/// `BlendColor(..., additive=false)` / `FillColorOnAlpha` (`ColorRect` on
/// dfAlpha). `opacity` is clamped to 0..=255; 0 does nothing.
#[allow(clippy::too_many_arguments)]
pub fn fill_color_on_alpha(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    color_rgb: u32,
    opacity: i64,
) {
    if opacity <= 0 {
        return;
    }
    let opa = opacity.min(255) as u32;
    let color = color_rgb & 0x00ffffff;
    if opa == 255 {
        let packed = 0xff000000 | color;
        fill_raw(px, w, h, clip, x, y, rw, rh, packed);
        return;
    }
    if let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) {
        if let Some(k) = crate::render::simd::kernels() {
            let dw = w as usize;
            if fill_buffer_ok(px, dw, x1, y1) {
                let count = x1 - x0;
                let lanes = k.lanes;
                let vec_count = count & !(lanes - 1);
                if vec_count > 0 {
                    let color_raw = swap_rb24(color);
                    let base = px.as_mut_ptr();
                    for py in y0..y1 {
                        let row = (py * dw + x0) * 4;
                        unsafe {
                            (k.const_color_alpha_blend_d)(
                                base.add(row) as *mut u32,
                                vec_count,
                                color_raw,
                                opa,
                            );
                        }
                        for col in vec_count..count {
                            unsafe {
                                apply_packed_at(base, row + col * 4, |d| {
                                    let dopa = d >> 24;
                                    let addr = (dopa + (opa << 8)) as usize;
                                    let alpha = ooo(addr);
                                    let c1 = color & 0xff00ff;
                                    let cm = color & 0xff00;
                                    let d1 = d & 0xff00ff;
                                    let d1 = d1
                                        .wrapping_add(
                                            (c1.wrapping_sub(d1).wrapping_mul(alpha)) >> 8,
                                        )
                                        & 0xff00ff;
                                    let dg = d & 0xff00;
                                    let dg = dg
                                        .wrapping_add(
                                            (cm.wrapping_sub(dg).wrapping_mul(alpha)) >> 8,
                                        )
                                        & 0xff00;
                                    let out_a = 255 - (((255 - dopa) * (255 - opa)) >> 8);
                                    d1 | dg | (out_a << 24)
                                });
                            }
                        }
                    }
                    return;
                }
            }
        }
    }
    fill_pixels(px, w, h, clip, x, y, rw, rh, |d| {
        let dopa = d >> 24;
        let addr = (dopa + (opa << 8)) as usize;
        let alpha = ooo(addr);
        let c1 = color & 0xff00ff;
        let cm = color & 0xff00;
        let d1 = d & 0xff00ff;
        let d1 = d1
            .wrapping_add((c1.wrapping_sub(d1).wrapping_mul(alpha)) >> 8)
            & 0xff00ff;
        let dg = d & 0xff00;
        let dg = dg.wrapping_add((cm.wrapping_sub(dg).wrapping_mul(alpha)) >> 8) & 0xff00;
        let out_a = 255 - (((255 - dopa) * (255 - opa)) >> 8);
        d1 | dg | (out_a << 24)
    });
}

/// `BlendColor(..., additive=true)` / `FillColorOnAddAlpha` (`ColorRect` on
/// dfAddAlpha).
#[allow(clippy::too_many_arguments)]
pub fn fill_color_on_add_alpha(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    color_rgb: u32,
    opacity: i64,
) {
    if opacity <= 0 {
        return;
    }
    let opa = opacity.min(255) as u32;
    let color = color_rgb & 0x00ffffff;
    if opa == 255 {
        fill_raw(px, w, h, clip, x, y, rw, rh, 0xff000000 | color);
        return;
    }
    let premul = mul_color(color, opa);
    let opa_inv = opa ^ 0xff;
    if let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) {
        if let Some(k) = crate::render::simd::kernels() {
            let dw = w as usize;
            if fill_buffer_ok(px, dw, x1, y1) {
                let count = x1 - x0;
                let lanes = k.lanes;
                let vec_count = count & !(lanes - 1);
                if vec_count > 0 {
                    let color_raw = swap_rb24(color);
                    let base = px.as_mut_ptr();
                    for py in y0..y1 {
                        let row = (py * dw + x0) * 4;
                        unsafe {
                            (k.const_color_alpha_blend_a)(
                                base.add(row) as *mut u32,
                                vec_count,
                                color_raw,
                                opa,
                            );
                        }
                        for col in vec_count..count {
                            unsafe {
                                apply_packed_at(base, row + col * 4, |d| {
                                    premulalpha_blend_a_ca(d, opa, opa_inv, premul)
                                });
                            }
                        }
                    }
                    return;
                }
            }
        }
    }
    fill_pixels(px, w, h, clip, x, y, rw, rh, |d| {
        premulalpha_blend_a_ca(d, opa, opa_inv, premul)
    });
}

/// `FillMask` (dfMask face): set the alpha byte.
#[allow(clippy::too_many_arguments)]
pub fn fill_mask(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    value: u8,
) {
    let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) else {
        return;
    };
    if let Some(k) = crate::render::simd::kernels() {
        let dw = w as usize;
        if fill_buffer_ok(px, dw, x1, y1) {
            let count = x1 - x0;
            let lanes = k.lanes;
            let vec_count = count & !(lanes - 1);
            if vec_count > 0 {
                let base = px.as_mut_ptr();
                for py in y0..y1 {
                    let row = (py * dw + x0) * 4;
                    unsafe {
                        (k.fill_mask)(base.add(row) as *mut u32, vec_count, value as u32);
                    }
                    for col in vec_count..count {
                        unsafe {
                            *base.add(row + col * 4 + 3) = value;
                        }
                    }
                }
                return;
            }
        }
    }
    for py in y0..y1 {
        for pxx in x0..x1 {
            let i = (py * w as usize + pxx) * 4 + 3;
            if i < px.len() {
                px[i] = value;
            }
        }
    }
}

/// `RemoveConstOpacity(rect, level)`: `level` 0..=255 strength of removal.
#[allow(clippy::too_many_arguments)]
pub fn remove_const_opacity_rect(
    px: &mut [u8],
    w: i64,
    h: i64,
    clip: Option<(i64, i64, i64, i64)>,
    x: i64,
    y: i64,
    rw: i64,
    rh: i64,
    level: i64,
) {
    if level <= 0 {
        return;
    }
    if level >= 255 {
        fill_mask(px, w, h, clip, x, y, rw, rh, 0);
        return;
    }
    let keep = (255 - level) as u32;
    if let Some((x0, y0, x1, y1)) = fill_bounds(w, h, clip, x, y, rw, rh) {
        if let Some(k) = crate::render::simd::kernels() {
            let dw = w as usize;
            if fill_buffer_ok(px, dw, x1, y1) {
                let count = x1 - x0;
                let lanes = k.lanes;
                let vec_count = count & !(lanes - 1);
                if vec_count > 0 {
                    let base = px.as_mut_ptr();
                    for py in y0..y1 {
                        let row = (py * dw + x0) * 4;
                        unsafe {
                            (k.remove_const_opacity)(
                                base.add(row) as *mut u32,
                                vec_count,
                                keep & 0xff,
                            );
                        }
                        for col in vec_count..count {
                            unsafe {
                                let p = base.add(row + col * 4) as *mut u32;
                                let d = std::ptr::read_unaligned(p);
                                let a = (d >> 24).wrapping_mul(keep) >> 8;
                                std::ptr::write_unaligned(
                                    p,
                                    (d & 0x00ffffff) | (a << 24),
                                );
                            }
                        }
                    }
                    return;
                }
            }
        }
    }
    fill_pixels(px, w, h, clip, x, y, rw, rh, |d| {
        let a = (d >> 24).wrapping_mul(keep) >> 8;
        (d & 0x00ffffff) | (a << 24)
    });
}

// ---------------------------------------------------------------------------
// Transitions (ConstAlphaBlend_SD / _d / _a)
// ---------------------------------------------------------------------------

#[inline]
fn blend_argb(b: u32, a: u32, ratio: u32) -> u32 {
    let b2 = b & 0x00ff00ff;
    let t = b2.wrapping_add((a & 0x00ff00ff).wrapping_sub(b2).wrapping_mul(ratio) >> 8) & 0x00ff00ff;
    let b2 = (b & 0xff00ff00) >> 8;
    let hi = b2
        .wrapping_add(((a & 0xff00ff00) >> 8).wrapping_sub(b2).wrapping_mul(ratio) >> 8)
        << 8;
    t | (hi & 0xff00ff00)
}

#[inline]
fn sd_const_alpha_blend_d(s1: u32, s2: u32, opa: u32) -> u32 {
    let opa_ = if opa > 127 { opa + 1 } else { opa };
    let iopa_ = if opa > 127 { 255 - opa } else { 256 - opa };
    let a1 = s1 >> 24;
    let a2 = s2 >> 24;
    let addr = (((a2.wrapping_mul(opa_) & 0xff00) + (a1.wrapping_mul(iopa_) >> 8)) as usize)
        & 0xffff;
    let alpha = ooo(addr);
    let mut s1_ = s1 & 0xff00ff;
    s1_ = s1_.wrapping_add((s2 & 0xff00ff).wrapping_sub(s1_).wrapping_mul(alpha) >> 8)
        & 0xff00ff;
    let g1 = s1 & 0xff00;
    let g2 = s2 & 0xff00;
    let out_a = (a1.wrapping_add(a2.wrapping_sub(a1).wrapping_mul(opa_) >> 8) & 0xff) << 24;
    s1_ | out_a
        | (g1.wrapping_add(g2.wrapping_sub(g1).wrapping_mul(alpha) >> 8) & 0xff00)
}

/// Crossfade two pixels according to the layer type, mirroring TVPTrans's
/// `CrossFade` (phase in 0..=255, src1 = current layer content, src2 = source).
/// The packed layout is 0xAARRGGBB; all blend primitives treat R/B
/// symmetrically so the same layout can also be fed from little-endian RGBA
/// bytes directly.
#[inline]
pub fn crossfade_packed(s1: u32, s2: u32, phase: u32, layer_type: i64) -> u32 {
    let opa = phase.min(255);
    if is_type_using_alpha(layer_type) {
        sd_const_alpha_blend_d(s1, s2, opa)
    } else if is_type_using_add_alpha(layer_type) {
        blend_argb(s1, s2, opa)
    } else {
        const_alpha_blend(s1, s2, opa)
    }
}

pub fn crossfade_pixel(a: [u8; 4], b: [u8; 4], phase: u32, layer_type: i64) -> [u8; 4] {
    let s1 = pack_px(a);
    let s2 = pack_px(b);
    unpack_px(crossfade_packed(s1, s2, phase, layer_type))
}

// ---------------------------------------------------------------------------
// Text drawing colour map (ApplyColorMap_d / _a / _HDA)
// ---------------------------------------------------------------------------

#[inline]
fn apply_color_map_d(d: u32, color: u32, s: u32) -> u32 {
    let c1 = color & 0xff00ff;
    let cm = color & 0xff00;
    let addr = ((s << 8) + (d >> 24)) as usize;
    let destalpha = negmul(addr);
    let sopa = ooo(addr);
    let d1 = d & 0xff00ff;
    let d1 = d1
        .wrapping_add(c1.wrapping_sub(d1).wrapping_mul(sopa) >> 8)
        & 0xff00ff;
    let dg = d & 0xff00;
    d1.wrapping_add(dg.wrapping_add(cm.wrapping_sub(dg).wrapping_mul(sopa) >> 8) & 0xff00)
        .wrapping_add(destalpha << 24)
}

#[inline]
fn apply_color_map_hda(d: u32, color: u32, s: u32) -> u32 {
    let c1 = color & 0xff00ff;
    let cm = color & 0xff00;
    let d1 = d & 0xff00ff;
    let d1 = (d1.wrapping_add(c1.wrapping_sub(d1).wrapping_mul(s) >> 8) & 0xff00ff)
        | (d & 0xff000000);
    let dg = d & 0xff00;
    d1 | ((dg.wrapping_add(cm.wrapping_sub(dg).wrapping_mul(s) >> 8)) & 0xff00)
}

#[inline]
fn apply_color_map_a(d: u32, color: u32, s: u32) -> u32 {
    let c1 = color & 0xff00ff;
    let cm = color & 0xff00;
    let tmp_v = ((s.wrapping_mul(c1) >> 8) & 0xff00ff)
        .wrapping_add((s.wrapping_mul(cm) >> 8) & 0xff00);
    let mut s_tmp = s as i64;
    s_tmp -= s_tmp >> 8;
    let sopa = s_tmp as u32;
    premulalpha_blend_a_ca(d, sopa, sopa ^ 0xff, tmp_v)
}

/// Blend a glyph coverage value onto a destination pixel for the given layer
/// draw face (`dfAlpha` / `dfOpaque` / `dfAddAlpha`). `color` is packed RGB in
/// our internal layout (R bits 16..23).
#[inline]
pub fn apply_glyph(d: u32, color_rgb: u32, cov: u8, opacity: u32, draw_face: i64) -> u32 {
    let opa = opacity.min(255);
    if opa == 0 || cov == 0 {
        return d;
    }
    let s = if opa == 255 {
        cov as u32
    } else {
        (cov as u32 * opa) >> 8
    };
    if s == 0 {
        return d;
    }
    match draw_face {
        DF_ADDALPHA => apply_color_map_a(d, color_rgb, s),
        DF_OPAQUE => apply_color_map_hda(d, color_rgb, s),
        _ => apply_color_map_d(d, color_rgb, s),
    }
}

/// Negative-opacity text drawing on `dfAlpha` (RemoveOpacity / RemoveOpacity_o).
#[inline]
pub fn apply_glyph_remove(d: u32, cov: u8, opacity_abs: u32) -> u32 {
    let da = d >> 24;
    if opacity_abs >= 255 {
        let na = (da.wrapping_mul(255 - cov as u32)) >> 8;
        return (d & 0x00ffffff) | (na << 24);
    }
    let opa_ = if opacity_abs > 127 {
        opacity_abs + 1
    } else {
        opacity_abs
    };
    let factor = 65535u32.saturating_sub(cov as u32 * opa_);
    let na = (da.wrapping_mul(factor)) >> 16;
    (d & 0x00ffffff) | ((na & 0xff) << 24)
}

// ---------------------------------------------------------------------------
// Conversions (Layer.convertType)
// ---------------------------------------------------------------------------

pub fn convert_alpha_to_add_alpha(px: &mut [u8]) {
    for chunk in px.chunks_exact_mut(4) {
        let v = pack_px([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let a = v >> 24;
        let nv = mul_color(v, a) | (v & 0xff000000);
        let o = unpack_px(nv);
        chunk.copy_from_slice(&o);
    }
}

pub fn convert_add_alpha_to_alpha(px: &mut [u8]) {
    for chunk in px.chunks_exact_mut(4) {
        let a = chunk[3] as u32;
        if a != 0 {
            let div = |c: u8| -> u8 { ((c as u32 * 255 + a / 2) / a).min(255) as u8 };
            // The original uses TVPDivTable (rounded division by alpha).
            let r = div(chunk[0]);
            let g = div(chunk[1]);
            let b = div(chunk[2]);
            chunk[0] = r;
            chunk[1] = g;
            chunk[2] = b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_METHODS: &[BltMethod] = &[
        BltMethod::Copy,
        BltMethod::CopyOnAlpha,
        BltMethod::CopyOnAddAlpha,
        BltMethod::Alpha,
        BltMethod::AlphaOnAlpha,
        BltMethod::AddAlpha,
        BltMethod::AddAlphaOnAddAlpha,
        BltMethod::AddAlphaOnAlpha,
        BltMethod::AlphaOnAddAlpha,
        BltMethod::Add,
        BltMethod::Sub,
        BltMethod::Mul,
        BltMethod::Dodge,
        BltMethod::Darken,
        BltMethod::Lighten,
        BltMethod::Screen,
        BltMethod::PsNormal,
        BltMethod::PsAdditive,
        BltMethod::PsSubtractive,
        BltMethod::PsMultiplicative,
        BltMethod::PsScreen,
        BltMethod::PsOverlay,
        BltMethod::PsHardLight,
        BltMethod::PsSoftLight,
        BltMethod::PsColorDodge,
        BltMethod::PsColorDodge5,
        BltMethod::PsColorBurn,
        BltMethod::PsLighten,
        BltMethod::PsDarken,
        BltMethod::PsDifference,
        BltMethod::PsDifference5,
        BltMethod::PsExclusion,
    ];

    fn rng(state: &mut u64) -> u32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        (x >> 16) as u32
    }

    fn scalar_fill_pixels(
        px: &mut [u8],
        w: i64,
        h: i64,
        clip: Option<(i64, i64, i64, i64)>,
        x: i64,
        y: i64,
        rw: i64,
        rh: i64,
        mut f: impl FnMut(u32) -> u32,
    ) {
        let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
        let cx0 = c0.max(0);
        let cy0 = c1.max(0);
        let cx1 = c2.min(w);
        let cy1 = c3.min(h);
        let x0 = x.max(cx0);
        let y0 = y.max(cy0);
        let x1 = (x + rw).min(cx1);
        let y1 = (y + rh).min(cy1);
        if x0 >= x1 || y0 >= y1 || w <= 0 || h <= 0 {
            return;
        }
        for py in y0..y1 {
            for pxx in x0..x1 {
                let i = ((py * w + pxx) * 4) as usize;
                if i + 4 > px.len() {
                    continue;
                }
                let d = pack_px([px[i], px[i + 1], px[i + 2], px[i + 3]]);
                let o = unpack_px(f(d));
                px[i..i + 4].copy_from_slice(&o);
            }
        }
    }

    fn scalar_fill_bytes(
        px: &mut [u8],
        w: i64,
        h: i64,
        clip: Option<(i64, i64, i64, i64)>,
        x: i64,
        y: i64,
        rw: i64,
        rh: i64,
        bytes: &[u8; 4],
    ) {
        let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
        let x0 = x.max(c0.max(0));
        let y0 = y.max(c1.max(0));
        let x1 = (x + rw).min(c2.min(w));
        let y1 = (y + rh).min(c3.min(h));
        if x0 >= x1 || y0 >= y1 || w <= 0 || h <= 0 {
            return;
        }
        for py in y0..y1 {
            for pxx in x0..x1 {
                let i = ((py * w + pxx) * 4) as usize;
                if i + 4 <= px.len() {
                    px[i..i + 4].copy_from_slice(bytes);
                }
            }
        }
    }

    #[test]
    fn blt_rect_simd_matches_scalar_for_all_methods() {
        if crate::render::simd::kernels().is_none() {
            return;
        }
        let mut seed = 0x1234_5678_9abc_def0u64;
        for &method in ALL_METHODS {
            for &op in &[1u32, 17, 128, 254, 255] {
                for &hda in &[false, true] {
                    for &w in &[1usize, 3, 7, 8, 9, 15, 16, 17, 31, 33] {
                        let h = 3usize;
                        let src: Vec<u8> = (0..w * h * 4)
                            .map(|_| (rng(&mut seed) & 0xff) as u8)
                            .collect();
                        let orig: Vec<u8> = (0..w * h * 4)
                            .map(|_| (rng(&mut seed) & 0xff) as u8)
                            .collect();
                        let mut got = orig.clone();
                        blt_rect(
                            &mut got, w, h, None, 0, 0, &src, w, h, 0, 0, w as i64, h as i64,
                            method, op, hda,
                        );
                        let mut want = orig.clone();
                        for i in 0..w * h {
                            let o = i * 4;
                            let d =
                                pack_px([want[o], want[o + 1], want[o + 2], want[o + 3]]);
                            let s = pack_px([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                            let r = unpack_px(apply_pixel(d, s, method, op, hda));
                            want[o..o + 4].copy_from_slice(&r);
                        }
                        assert_eq!(
                            got, want,
                            "method={:?} op={} hda={} w={}",
                            method, op, hda, w
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn blt_rect_offset_clip_matches_scalar() {
        if crate::render::simd::kernels().is_none() {
            return;
        }
        let mut seed = 0x0bad_f00d_cafe_beefu64;
        let (sw, sh) = (19usize, 7usize);
        let (dw, dh) = (23usize, 11usize);
        let (dx, dy) = (5i64, -2i64);
        let clip = Some((2i64, 0i64, 20i64, 9i64));
        let src: Vec<u8> = (0..sw * sh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        let orig: Vec<u8> = (0..dw * dh * 4)
            .map(|_| (rng(&mut seed) & 0xff) as u8)
            .collect();
        for &method in ALL_METHODS {
            for &(op, hda) in &[(255u32, false), (255, true), (137, false), (137, true)] {
                let mut got = orig.clone();
                blt_rect(
                    &mut got, dw, dh, clip, dx, dy, &src, sw, sh, 0, 0, sw as i64, sh as i64,
                    method, op, hda,
                );
                let mut want = orig.clone();
                for sy in 0..sh {
                    for sx in 0..sw {
                        let tx = dx + sx as i64;
                        let ty = dy + sy as i64;
                        if tx < clip.unwrap().0
                            || tx >= clip.unwrap().2
                            || ty < clip.unwrap().1
                            || ty >= clip.unwrap().3
                            || tx < 0
                            || ty < 0
                            || tx >= dw as i64
                            || ty >= dh as i64
                        {
                            continue;
                        }
                        let si = (sy * sw + sx) * 4;
                        let di = (ty as usize * dw + tx as usize) * 4;
                        let d =
                            pack_px([want[di], want[di + 1], want[di + 2], want[di + 3]]);
                        let s =
                            pack_px([src[si], src[si + 1], src[si + 2], src[si + 3]]);
                        let r = unpack_px(apply_pixel(d, s, method, op, hda));
                        want[di..di + 4].copy_from_slice(&r);
                    }
                }
                assert_eq!(
                    got, want,
                    "method={:?} op={} hda={}",
                    method, op, hda
                );
            }
        }
    }

    #[test]
    fn fills_simd_match_scalar_reference() {
        if crate::render::simd::kernels().is_none() {
            return;
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let (w, h) = (19i64, 5i64);
        let cases: &[(i64, i64, i64, i64, Option<(i64, i64, i64, i64)>)] = &[
            (2, 1, 15, 4, Some((1, 0, 17, 4))),
            (12, 3, 13, 5, None),
            (-3, -2, 10, 3, Some((0, 0, w, h))),
        ];
        for &(x, y, rw, rh, clip) in cases {
            for _round in 0..2 {
                let orig: Vec<u8> = (0..(w * h * 4) as usize)
                    .map(|_| (rng(&mut seed) & 0xff) as u8)
                    .collect();
                {
                    let argb = rng(&mut seed);
                    let mut got = orig.clone();
                    let mut want = orig.clone();
                    fill_raw(&mut got, w, h, clip, x, y, rw, rh, argb);
                    let bytes = unpack_px(argb);
                    scalar_fill_bytes(&mut want, w, h, clip, x, y, rw, rh, &bytes);
                    assert_eq!(got, want, "fill_raw");
                }
                for &opa in &[1i64, 37, 128, 254, 255] {
                    let color = rng(&mut seed) & 0x00ffffff;
                    let mut got = orig.clone();
                    fill_color(&mut got, w, h, clip, x, y, rw, rh, color, opa);
                    let mut want = orig.clone();
                    let opa_u = opa.clamp(0, 255) as u32;
                    let inv = 255 - opa_u;
                    let c1 = (color & 0xff00ff) * opa_u;
                    let cm = (color & 0xff00) * opa_u;
                    scalar_fill_pixels(&mut want, w, h, clip, x, y, rw, rh, |d| {
                        if opa_u == 255 {
                            (d & 0xff000000) | color
                        } else {
                            (d & 0xff000000)
                                .wrapping_add(
                                    (((d & 0xff00ff) * inv).wrapping_add(c1) >> 8) & 0xff00ff,
                                )
                                .wrapping_add(
                                    (((d & 0xff00) * inv).wrapping_add(cm) >> 8) & 0xff00,
                                )
                        }
                    });
                    assert_eq!(got, want, "fill_color opa={}", opa);
                }
                for &opa in &[1i64, 37, 128, 254, 255] {
                    let color = rng(&mut seed) & 0x00ffffff;
                    let mut got = orig.clone();
                    fill_color_on_alpha(&mut got, w, h, clip, x, y, rw, rh, color, opa);
                    let mut want = orig.clone();
                    if opa >= 255 {
                        let bytes = unpack_px(0xff000000 | color);
                        scalar_fill_bytes(&mut want, w, h, clip, x, y, rw, rh, &bytes);
                    } else {
                        let opa_u = opa.min(255) as u32;
                        scalar_fill_pixels(&mut want, w, h, clip, x, y, rw, rh, |d| {
                            let dopa = d >> 24;
                            let addr = (dopa + (opa_u << 8)) as usize;
                            let alpha = ooo(addr);
                            let c1 = color & 0xff00ff;
                            let cm = color & 0xff00;
                            let d1 = d & 0xff00ff;
                            let d1 = d1
                                .wrapping_add(
                                    (c1.wrapping_sub(d1).wrapping_mul(alpha)) >> 8,
                                )
                                & 0xff00ff;
                            let dg = d & 0xff00;
                            let dg = dg
                                .wrapping_add(
                                    (cm.wrapping_sub(dg).wrapping_mul(alpha)) >> 8,
                                )
                                & 0xff00;
                            let out_a = 255 - (((255 - dopa) * (255 - opa_u)) >> 8);
                            d1 | dg | (out_a << 24)
                        });
                    }
                    assert_eq!(got, want, "fill_color_on_alpha opa={}", opa);
                }
                for &opa in &[1i64, 37, 128, 254, 255] {
                    let color = rng(&mut seed) & 0x00ffffff;
                    let mut got = orig.clone();
                    fill_color_on_add_alpha(&mut got, w, h, clip, x, y, rw, rh, color, opa);
                    let mut want = orig.clone();
                    if opa >= 255 {
                        let bytes = unpack_px(0xff000000 | color);
                        scalar_fill_bytes(&mut want, w, h, clip, x, y, rw, rh, &bytes);
                    } else {
                        let opa_u = opa.min(255) as u32;
                        let premul = mul_color(color, opa_u);
                        let opa_inv = opa_u ^ 0xff;
                        scalar_fill_pixels(&mut want, w, h, clip, x, y, rw, rh, |d| {
                            premulalpha_blend_a_ca(d, opa_u, opa_inv, premul)
                        });
                    }
                    assert_eq!(got, want, "fill_color_on_add_alpha opa={}", opa);
                }
                for &v in &[0u8, 1, 123, 255] {
                    let mut got = orig.clone();
                    let mut want = orig.clone();
                    fill_mask(&mut got, w, h, clip, x, y, rw, rh, v);
                    let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
                    let x0 = x.max(c0.max(0));
                    let y0 = y.max(c1.max(0));
                    let x1 = (x + rw).min(c2.min(w));
                    let y1 = (y + rh).min(c3.min(h));
                    if x0 < x1 && y0 < y1 {
                        for py in y0..y1 {
                            for pxx in x0..x1 {
                                want[((py * w + pxx) * 4 + 3) as usize] = v;
                            }
                        }
                    }
                    assert_eq!(got, want, "fill_mask");
                }
                for &level in &[1i64, 64, 200, 255] {
                    let mut got = orig.clone();
                    let mut want = orig.clone();
                    remove_const_opacity_rect(&mut got, w, h, clip, x, y, rw, rh, level);
                    if level >= 255 {
                        let (c0, c1, c2, c3) = clip.unwrap_or((0, 0, w, h));
                        let x0 = x.max(c0.max(0));
                        let y0 = y.max(c1.max(0));
                        let x1 = (x + rw).min(c2.min(w));
                        let y1 = (y + rh).min(c3.min(h));
                        if x0 < x1 && y0 < y1 {
                            for py in y0..y1 {
                                for pxx in x0..x1 {
                                    want[((py * w + pxx) * 4 + 3) as usize] = 0;
                                }
                            }
                        }
                    } else {
                        let keep = (255 - level) as u32;
                        scalar_fill_pixels(&mut want, w, h, clip, x, y, rw, rh, |d| {
                            let a = (d >> 24).wrapping_mul(keep) >> 8;
                            (d & 0x00ffffff) | (a << 24)
                        });
                    }
                    assert_eq!(got, want, "remove_const_opacity level={}", level);
                }
            }
        }
    }
}
