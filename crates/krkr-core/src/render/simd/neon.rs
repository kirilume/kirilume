//! NEON backend for the SIMD row kernels (AArch64 / ARMv7 with NEON).
//!
//! AArch64 has NEON in the baseline; 32-bit ARM selects this path at runtime
//! through `std::arch::is_arm_feature_detected!("neon")`.

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "arm")]
use std::arch::arm::*;

type V = uint32x4_t;
const LANES: usize = 4;

#[inline(always)]
unsafe fn set1(v: u32) -> V {
    vdupq_n_u32(v)
}
#[inline(always)]
unsafe fn load(p: *const u32) -> V {
    vld1q_u32(p)
}
#[inline(always)]
unsafe fn store(p: *mut u32, v: V) {
    vst1q_u32(p, v)
}
#[inline(always)]
unsafe fn add(a: V, b: V) -> V {
    vaddq_u32(a, b)
}
#[inline(always)]
unsafe fn sub(a: V, b: V) -> V {
    vsubq_u32(a, b)
}
#[inline(always)]
unsafe fn mul(a: V, b: V) -> V {
    vmulq_u32(a, b)
}
#[inline(always)]
unsafe fn and_(a: V, b: V) -> V {
    vandq_u32(a, b)
}
#[inline(always)]
unsafe fn or_(a: V, b: V) -> V {
    vorrq_u32(a, b)
}
#[inline(always)]
unsafe fn xor_(a: V, b: V) -> V {
    veorq_u32(a, b)
}
#[inline(always)]
unsafe fn srli<const N: i32>(a: V) -> V {
    vshrq_n_u32::<N>(a)
}
#[inline(always)]
unsafe fn srai<const N: i32>(a: V) -> V {
    vreinterpretq_u32_s32(vshrq_n_s32::<N>(vreinterpretq_s32_u32(a)))
}
#[inline(always)]
unsafe fn slli<const N: i32>(a: V) -> V {
    vshlq_n_u32::<N>(a)
}
#[inline(always)]
unsafe fn iota() -> V {
    static IDX: [u32; 4] = [0, 1, 2, 3];
    vld1q_u32(IDX.as_ptr())
}
#[inline(always)]
unsafe fn gather_bytes(base: *const u8, byte_offsets: V) -> V {
    let mut off = [0u32; 4];
    vst1q_u32(off.as_mut_ptr(), byte_offsets);
    let out = [
        std::ptr::read_unaligned(base.add(off[0] as usize) as *const u32),
        std::ptr::read_unaligned(base.add(off[1] as usize) as *const u32),
        std::ptr::read_unaligned(base.add(off[2] as usize) as *const u32),
        std::ptr::read_unaligned(base.add(off[3] as usize) as *const u32),
    ];
    vld1q_u32(out.as_ptr())
}
#[inline(always)]
unsafe fn lookup16(table: *const u16, idx: V) -> V {
    let mut ix = [0u32; 4];
    vst1q_u32(ix.as_mut_ptr(), idx);
    let out = [
        *table.add(ix[0] as usize) as u32,
        *table.add(ix[1] as usize) as u32,
        *table.add(ix[2] as usize) as u32,
        *table.add(ix[3] as usize) as u32,
    ];
    vld1q_u32(out.as_ptr())
}

include!("kernels_impl.rs");

pub(super) fn kernels() -> super::Kernels {
    build_kernels!(LANES)
}
