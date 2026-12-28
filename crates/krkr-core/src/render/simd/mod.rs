//! SIMD row kernels for the software renderer.
//!
//! Mirrors the reference C++ TVPGL SIMD design
//! (`core/render/gl/tvpgl_simd_kernels.h`, `tvpgl_avx2.cpp`, `tvpgl_neon.cpp`):
//! one shared set of 32-bit lane kernels instantiated for AVX2 (8 pixels per
//! vector) and NEON (4 pixels per vector), selected at runtime from CPU
//! capabilities.
//!
//! All kernels work on raw little-endian RGBA pixel words
//! (`A<<24 | B<<16 | G<<8 | R`) exactly like the scalar blend code in
//! `layer_blend.rs`. Every TVP blend formula is symmetric in the R/B bytes, so
//! the same lane formulas as the C++ backend apply directly to these buffers.
//! Kernels only process complete vector groups; callers handle the remaining
//! pixels with the scalar formulas.

#![allow(dead_code)]

use std::sync::OnceLock;

pub(crate) type RowFn = unsafe fn(*mut u32, *const u32, usize, u32);
/// Stretch nearest row: `(dest, len, src_row, srcstart, srcstep, opa)`, both
/// source coordinates in 16.16 fixed point.
pub(crate) type StretchFn = unsafe fn(*mut u32, usize, *const u32, i32, i32, u32);
/// Affine nearest row: `(dest, len, src, sx, sy, stepx, stepy, srcpitch, opa)`
/// with 16.16 fixed-point source coordinates and a byte row pitch.
pub(crate) type AffineFn = unsafe fn(*mut u32, usize, *const u32, i32, i32, i32, i32, i32, u32);
pub(crate) type FillArgsFn = unsafe fn(*mut u32, usize, u32);
pub(crate) type FillColorFn = unsafe fn(*mut u32, usize, u32, u32);

/// Blend operation ids shared by the row / stretch / affine kernel tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum KernelOp {
    CopyColor = 0,
    CopyOpaque,
    ConstAlpha,
    ConstAlphaA,
    AlphaFull,
    AlphaOpa,
    TableSrc,
    TableSrcOpa,
    TableConst,
    AdditiveAlphaFull,
    AdditiveAlphaOpa,
    AdditiveAlphaAFull,
    AdditiveAlphaAOpa,
    AlphaPremulFull,
    AlphaPremulOpa,
    AddFull,
    AddOpa,
    SubFull,
    SubOpa,
    MulFull,
    MulOpa,
    ScreenFull,
    ScreenOpa,
    DarkenFull,
    DarkenOpa,
    LightenFull,
    LightenOpa,
}

pub(crate) const KERNEL_OP_COUNT: usize = 27;

/// Selected SIMD backend kernels. `lanes` is the vector width in pixels.
pub(crate) struct Kernels {
    pub lanes: usize,
    pub row: [RowFn; KERNEL_OP_COUNT],
    pub stretch: [StretchFn; KERNEL_OP_COUNT],
    pub affine: [AffineFn; KERNEL_OP_COUNT],

    pub fill_argb: FillArgsFn,
    pub fill_color: FillArgsFn,
    pub fill_mask: FillArgsFn,
    pub remove_const_opacity: FillArgsFn,
    pub const_color_alpha_blend: FillColorFn,
    pub const_color_alpha_blend_d: FillColorFn,
    pub const_color_alpha_blend_a: FillColorFn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    Scalar,
    Avx2,
    Neon,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod avx2;
#[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
mod neon;

fn detect_backend() -> Backend {
    // Same override semantics as the reference `NIMBUS_TVPGL_BACKEND`
    // (`c`/`scalar`/`off`/`0` disable SIMD, `avx2`/`neon` force a backend).
    let env = std::env::var("KRKR_SIMD_BACKEND")
        .ok()
        .or_else(|| std::env::var("NIMBUS_TVPGL_BACKEND").ok());
    let mode = env.as_deref().map(str::trim).unwrap_or("").to_ascii_lowercase();
    let auto = mode.is_empty() || mode == "auto";
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm")))]
    let _ = auto;
    if matches!(mode.as_str(), "c" | "scalar" | "off" | "0" | "none") {
        return Backend::Scalar;
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if (auto || mode == "avx2") && std::arch::is_x86_feature_detected!("avx2") {
            return Backend::Avx2;
        }
        return Backend::Scalar;
    }
    #[cfg(target_arch = "aarch64")]
    {
        if auto || mode == "neon" {
            return Backend::Neon;
        }
        return Backend::Scalar;
    }
    #[cfg(target_arch = "arm")]
    {
        if (auto || mode == "neon") && std::arch::is_arm_feature_detected!("neon") {
            return Backend::Neon;
        }
        return Backend::Scalar;
    }
    #[allow(unreachable_code)]
    Backend::Scalar
}

/// Active SIMD backend (resolved once).
pub(crate) fn active_backend() -> Backend {
    static BACKEND: OnceLock<Backend> = OnceLock::new();
    *BACKEND.get_or_init(detect_backend)
}

/// Active backend kernels, or `None` when running the scalar path.
pub(crate) fn kernels() -> Option<&'static Kernels> {
    static KERNELS: OnceLock<Option<Kernels>> = OnceLock::new();
    KERNELS
        .get_or_init(|| match active_backend() {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Backend::Avx2 => Some(avx2::kernels()),
            #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
            Backend::Neon => Some(neon::kernels()),
            _ => None,
        })
        .as_ref()
}

/// SIMD vector width in pixels (1 when the scalar path is active).
pub(crate) fn lanes() -> usize {
    kernels().map(|k| k.lanes).unwrap_or(1)
}
