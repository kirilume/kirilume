//! AVX2 backend for the SIMD row kernels (x86 / x86_64).
//!
//! Selected at runtime after CPUID/XGETBV detection through
//! `std::arch::is_x86_feature_detected!("avx2")`.

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;
#[cfg(target_arch = "x86")]
use std::arch::x86::*;

type V = __m256i;
const LANES: usize = 8;

#[inline(always)]
unsafe fn set1(v: u32) -> V {
    _mm256_set1_epi32(v as i32)
}
#[inline(always)]
unsafe fn load(p: *const u32) -> V {
    _mm256_loadu_si256(p as *const __m256i)
}
#[inline(always)]
unsafe fn store(p: *mut u32, v: V) {
    _mm256_storeu_si256(p as *mut __m256i, v)
}
#[inline(always)]
unsafe fn add(a: V, b: V) -> V {
    _mm256_add_epi32(a, b)
}
#[inline(always)]
unsafe fn sub(a: V, b: V) -> V {
    _mm256_sub_epi32(a, b)
}
#[inline(always)]
unsafe fn mul(a: V, b: V) -> V {
    _mm256_mullo_epi32(a, b)
}
#[inline(always)]
unsafe fn and_(a: V, b: V) -> V {
    _mm256_and_si256(a, b)
}
#[inline(always)]
unsafe fn or_(a: V, b: V) -> V {
    _mm256_or_si256(a, b)
}
#[inline(always)]
unsafe fn xor_(a: V, b: V) -> V {
    _mm256_xor_si256(a, b)
}
#[inline(always)]
unsafe fn srli<const N: i32>(a: V) -> V {
    _mm256_srli_epi32::<N>(a)
}
#[inline(always)]
unsafe fn srai<const N: i32>(a: V) -> V {
    _mm256_srai_epi32::<N>(a)
}
#[inline(always)]
unsafe fn slli<const N: i32>(a: V) -> V {
    _mm256_slli_epi32::<N>(a)
}
#[inline(always)]
unsafe fn iota() -> V {
    _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7)
}
#[inline(always)]
unsafe fn gather_bytes(base: *const u8, byte_offsets: V) -> V {
    let mut off = [0u32; 8];
    _mm256_storeu_si256(off.as_mut_ptr() as *mut __m256i, byte_offsets);
    let ld = |i: usize| -> i32 {
        std::ptr::read_unaligned(base.add(off[i] as usize) as *const u32) as i32
    };
    _mm256_setr_epi32(ld(0), ld(1), ld(2), ld(3), ld(4), ld(5), ld(6), ld(7))
}
#[inline(always)]
unsafe fn lookup16(table: *const u16, idx: V) -> V {
    let mut ix = [0u32; 8];
    _mm256_storeu_si256(ix.as_mut_ptr() as *mut __m256i, idx);
    _mm256_setr_epi32(
        *table.add(ix[0] as usize) as i32,
        *table.add(ix[1] as usize) as i32,
        *table.add(ix[2] as usize) as i32,
        *table.add(ix[3] as usize) as i32,
        *table.add(ix[4] as usize) as i32,
        *table.add(ix[5] as usize) as i32,
        *table.add(ix[6] as usize) as i32,
        *table.add(ix[7] as usize) as i32,
    )
}

include!("kernels_impl.rs");

pub(super) fn kernels() -> super::Kernels {
    build_kernels!(LANES)
}
