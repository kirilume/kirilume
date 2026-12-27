//! Shared helpers for the Rust-native transition handler plugins
//! (`extrans.dll` / `extNagano.dll`), mirroring the reference `common.h`
//! helpers and the packed-ARGB pixel layout used by `krkr-core`.

#[inline]
pub fn pack4(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

/// `Blend` from the reference `plugins/extrans/common.h` (also used verbatim
/// by `plugins/extNagano/common.h`): mix each ARGB channel of `a` toward `b`
/// with `opa` in 0..=255 using unsigned 32-bit wrapping arithmetic.
#[inline]
pub fn blend_packed(a: u32, b: u32, opa: i32) -> u32 {
    let opa = opa as u32;
    let tmp = a & 0x0000_00ff;
    let mut ret = 0x0000_00ff
        & tmp.wrapping_add(
            (b & 0x0000_00ff)
                .wrapping_sub(tmp)
                .wrapping_mul(opa)
                >> 8,
        );
    let tmp = a & 0x0000_ff00;
    ret |= 0x0000_ff00
        & tmp.wrapping_add(
            (b & 0x0000_ff00)
                .wrapping_sub(tmp)
                .wrapping_mul(opa)
                >> 8,
        );
    let tmp = a & 0x00ff_0000;
    ret |= 0x00ff_0000
        & tmp.wrapping_add(
            (b & 0x00ff_0000)
                .wrapping_sub(tmp)
                .wrapping_mul(opa)
                >> 8,
        );
    let tmp = a >> 24;
    ret |= (0x0000_00ff
        & tmp.wrapping_add((b >> 24).wrapping_sub(tmp).wrapping_mul(opa) >> 8))
        << 24;
    ret
}

/// One scanline of a frame source, or `None` when out of range.
#[inline]
pub fn px_row(buf: &[u8], w: usize, h: usize, y: i64) -> Option<&[u8]> {
    if y < 0 || y >= h as i64 {
        return None;
    }
    let start = (y as usize).checked_mul(w)?.checked_mul(4)?;
    let end = start.checked_add(w.checked_mul(4)?)?;
    if end <= buf.len() {
        Some(&buf[start..end])
    } else {
        None
    }
}

/// One scanline for writing in the destination RGBA buffer.
#[inline]
pub fn out_row_mut(out: &mut [u8], w: usize, h: usize, y: i64) -> Option<&mut [u8]> {
    if y < 0 || y >= h as i64 {
        return None;
    }
    let start = (y as usize).checked_mul(w)?.checked_mul(4)?;
    let end = start.checked_add(w.checked_mul(4)?)?;
    if end <= out.len() {
        Some(&mut out[start..end])
    } else {
        None
    }
}

/// Packed pixel read from a source scanline (bounds checked).
#[inline]
pub fn row_get(row: Option<&[u8]>, x: i64) -> u32 {
    let Some(row) = row else {
        return 0;
    };
    if x < 0 {
        return 0;
    }
    let o = (x as usize) * 4;
    if o + 4 > row.len() {
        return 0;
    }
    pack4(row[o], row[o + 1], row[o + 2], row[o + 3])
}

/// Packed pixel write into a destination scanline (bounds checked).
#[inline]
pub fn row_put(row: &mut [u8], x: usize, v: u32) {
    let o = x * 4;
    if o + 4 <= row.len() {
        row[o] = ((v >> 16) & 0xff) as u8;
        row[o + 1] = ((v >> 8) & 0xff) as u8;
        row[o + 2] = (v & 0xff) as u8;
        row[o + 3] = ((v >> 24) & 0xff) as u8;
    }
}

/// Copy a frame source row as RGBA directly (used by pixel-preserving
/// transitions such as scanline / book endpoints).
#[inline]
pub fn copy_src_row(src_row: Option<&[u8]>, out_row: &mut [u8], width: usize) {
    if let Some(src_row) = src_row {
        let n = width.min(out_row.len() / 4).min(src_row.len() / 4);
        out_row[..n * 4].copy_from_slice(&src_row[..n * 4]);
    }
}

/// `wave` transition blend selection: `TVPConstAlphaBlend_SD_d` for
/// `ltAlpha`, `TVPConstAlphaBlend_SD_a` for `ltAddAlpha`, else
/// `TVPConstAlphaBlend_SD` (see `plugins/extrans/wave.cpp`).
#[inline]
pub fn wave_blend_px(s1: u32, s2: u32, phase: i32, layer_type: i64) -> u32 {
    let effective = if layer_type == 2 {
        2 // ltAlpha
    } else if layer_type == 12 {
        12 // ltAddAlpha
    } else {
        1 // ltOpaque: plain TVPConstAlphaBlend_SD
    };
    krkr_core::render::layer_blend::crossfade_packed(
        s1,
        s2,
        phase.clamp(0, 255) as u32,
        effective,
    )
}

/// MSVC CRT `rand()` (seed 1) equivalent, shared by extNagano providers that
/// use `rand()` (book direction / multiripple source placement).
pub fn crt_rand() -> i32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEED: AtomicU32 = AtomicU32::new(1);
    let mut cur = SEED.load(Ordering::Relaxed);
    loop {
        let next = cur.wrapping_mul(214013).wrapping_add(2531011);
        match SEED.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return ((next >> 16) & 0x7fff) as i32,
            Err(actual) => cur = actual,
        }
    }
}

/// Generic failure message matching the reference providers' `TJS_E_FAIL`.
pub const START_FAILED: &str =
    "Transition handler error iTVPTransHandlerProvider::StartTransition failed";
