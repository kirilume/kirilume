// Shared kernel bodies, included from `avx2.rs` / `neon.rs`.
//
// The including module defines the 32-bit-lane primitives:
//   type V; const LANES: usize;
//   set1, load, store, add, sub, mul, and_, or_, xor_,
//   srli::<N>, srai::<N>, slli::<N>, lookup16
//
// Entry kernels carry the required `target_feature` attribute through
// `simd_entry!`; internal helpers are `#[inline(always)]` and get inlined into
// those entry functions.

macro_rules! simd_entry {
    ($(#[$meta:meta])* pub unsafe fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $body:block) => {
        $(#[$meta])*
        #[cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), target_feature(enable = "avx2"))]
        #[cfg_attr(target_arch = "arm", target_feature(enable = "neon"))]
        pub unsafe fn $name($($arg: $ty),*) $body
    };
}

macro_rules! row_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(dest: *mut u32, src: *const u32, len: usize, opa: u32) {
                let opa_v = set1(opa);
                let mut i = 0usize;
                while i + LANES <= len {
                    let d = load(dest.add(i));
                    let s = load(src.add(i));
                    store(dest.add(i), $op(d, s, opa_v));
                    i += LANES;
                }
            }
        }
    };
}

macro_rules! row_table_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(dest: *mut u32, src: *const u32, len: usize, opa: u32) {
                let opa_v = set1(opa);
                let table = crate::render::layer_blend::blend_table_ptr();
                let mut i = 0usize;
                while i + LANES <= len {
                    let d = load(dest.add(i));
                    let s = load(src.add(i));
                    store(dest.add(i), $op(d, s, opa_v, table));
                    i += LANES;
                }
            }
        }
    };
}

macro_rules! stretch_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(
                dest: *mut u32,
                len: usize,
                src: *const u32,
                srcstart: i32,
                srcstep: i32,
                opa: u32,
            ) {
                let opa_v = set1(opa);
                let iota_v = iota();
                let step_v = set1(srcstep as u32);
                let base = src as *const u8;
                let mut i = 0usize;
                let mut cur = srcstart;
                while i + LANES <= len {
                    let pos = add(set1(cur as u32), mul(iota_v, step_v));
                    let col = srai::<16>(pos);
                    let s = gather_bytes(base, slli::<2>(col));
                    let d = load(dest.add(i));
                    store(dest.add(i), $op(d, s, opa_v));
                    cur = cur.wrapping_add((LANES as i32).wrapping_mul(srcstep));
                    i += LANES;
                }
            }
        }
    };
}

macro_rules! stretch_table_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(
                dest: *mut u32,
                len: usize,
                src: *const u32,
                srcstart: i32,
                srcstep: i32,
                opa: u32,
            ) {
                let opa_v = set1(opa);
                let iota_v = iota();
                let step_v = set1(srcstep as u32);
                let base = src as *const u8;
                let table = crate::render::layer_blend::blend_table_ptr();
                let mut i = 0usize;
                let mut cur = srcstart;
                while i + LANES <= len {
                    let pos = add(set1(cur as u32), mul(iota_v, step_v));
                    let col = srai::<16>(pos);
                    let s = gather_bytes(base, slli::<2>(col));
                    let d = load(dest.add(i));
                    store(dest.add(i), $op(d, s, opa_v, table));
                    cur = cur.wrapping_add((LANES as i32).wrapping_mul(srcstep));
                    i += LANES;
                }
            }
        }
    };
}

macro_rules! affine_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(
                dest: *mut u32,
                len: usize,
                src: *const u32,
                sx: i32,
                sy: i32,
                stepx: i32,
                stepy: i32,
                srcpitch: i32,
                opa: u32,
            ) {
                let opa_v = set1(opa);
                let iota_v = iota();
                let stepx_v = set1(stepx as u32);
                let stepy_v = set1(stepy as u32);
                let pitch_v = set1(srcpitch as u32);
                let base = src as *const u8;
                let mut i = 0usize;
                let mut curx = sx;
                let mut cury = sy;
                while i + LANES <= len {
                    let xs = srai::<16>(add(set1(curx as u32), mul(iota_v, stepx_v)));
                    let ys = srai::<16>(add(set1(cury as u32), mul(iota_v, stepy_v)));
                    let offs = add(mul(ys, pitch_v), slli::<2>(xs));
                    let s = gather_bytes(base, offs);
                    let d = load(dest.add(i));
                    store(dest.add(i), $op(d, s, opa_v));
                    curx = curx.wrapping_add((LANES as i32).wrapping_mul(stepx));
                    cury = cury.wrapping_add((LANES as i32).wrapping_mul(stepy));
                    i += LANES;
                }
            }
        }
    };
}

macro_rules! affine_table_entry {
    ($name:ident, $op:ident) => {
        simd_entry! {
            pub unsafe fn $name(
                dest: *mut u32,
                len: usize,
                src: *const u32,
                sx: i32,
                sy: i32,
                stepx: i32,
                stepy: i32,
                srcpitch: i32,
                opa: u32,
            ) {
                let opa_v = set1(opa);
                let iota_v = iota();
                let stepx_v = set1(stepx as u32);
                let stepy_v = set1(stepy as u32);
                let pitch_v = set1(srcpitch as u32);
                let base = src as *const u8;
                let table = crate::render::layer_blend::blend_table_ptr();
                let mut i = 0usize;
                let mut curx = sx;
                let mut cury = sy;
                while i + LANES <= len {
                    let xs = srai::<16>(add(set1(curx as u32), mul(iota_v, stepx_v)));
                    let ys = srai::<16>(add(set1(cury as u32), mul(iota_v, stepy_v)));
                    let offs = add(mul(ys, pitch_v), slli::<2>(xs));
                    let s = gather_bytes(base, offs);
                    let d = load(dest.add(i));
                    store(dest.add(i), $op(d, s, opa_v, table));
                    curx = curx.wrapping_add((LANES as i32).wrapping_mul(stepx));
                    cury = cury.wrapping_add((LANES as i32).wrapping_mul(stepy));
                    i += LANES;
                }
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Pixel primitives (port of tvpgl_simd_kernels.h `Px`)
// ---------------------------------------------------------------------------

#[inline(always)]
unsafe fn ch_r(p: V) -> V {
    and_(p, set1(0xff))
}
#[inline(always)]
unsafe fn ch_g(p: V) -> V {
    and_(srli::<8>(p), set1(0xff))
}
#[inline(always)]
unsafe fn ch_b(p: V) -> V {
    and_(srli::<16>(p), set1(0xff))
}
#[inline(always)]
unsafe fn ch_a(p: V) -> V {
    srli::<24>(p)
}
#[inline(always)]
unsafe fn alpha_mask(p: V) -> V {
    and_(p, set1(0xff000000))
}
#[inline(always)]
unsafe fn all_ff() -> V {
    set1(0xffffffff)
}
#[inline(always)]
unsafe fn not_(p: V) -> V {
    xor_(p, all_ff())
}
#[inline(always)]
unsafe fn pack_rgb(r: V, g: V, b: V) -> V {
    or_(or_(r, slli::<8>(g)), slli::<16>(b))
}
#[inline(always)]
unsafe fn lerp_ch(d: V, s: V, w: V) -> V {
    add(d, srai::<8>(mul(sub(s, d), w)))
}
#[inline(always)]
unsafe fn lerp_rgb(d: V, s: V, w: V) -> V {
    pack_rgb(
        lerp_ch(ch_r(d), ch_r(s), w),
        lerp_ch(ch_g(d), ch_g(s), w),
        lerp_ch(ch_b(d), ch_b(s), w),
    )
}
#[inline(always)]
unsafe fn sat_add(a: V, b: V) -> V {
    let mut tmp = and_(
        add(and_(a, b), and_(srli::<1>(xor_(a, b)), set1(0x7f7f7f7f))),
        set1(0x80808080),
    );
    tmp = sub(slli::<1>(tmp), srli::<7>(tmp));
    or_(sub(add(a, b), tmp), tmp)
}
#[inline(always)]
unsafe fn scale_rgb(x: V, w: V) -> V {
    let rb = and_(
        srli::<8>(mul(and_(x, set1(0xff00ff)), w)),
        set1(0xff00ff),
    );
    let gg = and_(
        srli::<8>(mul(and_(x, set1(0xff00)), w)),
        set1(0xff00),
    );
    add(rb, gg)
}
#[inline(always)]
unsafe fn scale_all(x: V, w: V) -> V {
    let t1 = and_(
        srli::<8>(mul(and_(x, set1(0xff00ff)), w)),
        set1(0xff00ff),
    );
    let t2 = and_(
        mul(and_(srli::<8>(x), set1(0xff00ff)), w),
        set1(0xff00ff00),
    );
    add(t1, t2)
}
#[inline(always)]
unsafe fn mul_color(color: V, fac: V) -> V {
    let m1 = and_(mul(and_(color, set1(0x00ff00)), fac), set1(0x00ff0000));
    let m2 = and_(mul(and_(color, set1(0xff00ff)), fac), set1(0xff00ff00));
    srli::<8>(add(m1, m2))
}
#[inline(always)]
unsafe fn alpha_to_premul(s: V) -> V {
    or_(mul_color(s, ch_a(s)), alpha_mask(s))
}
#[inline(always)]
unsafe fn premul_na(d: V, s: V) -> V {
    let sopa = sub(set1(255), ch_a(s));
    sat_add(scale_rgb(d, sopa), s)
}
#[inline(always)]
unsafe fn premul_aa(d: V, s: V) -> V {
    let da0 = ch_a(d);
    let sa0 = ch_a(s);
    let mut da = sub(add(da0, sa0), srli::<8>(mul(da0, sa0)));
    da = sub(da, srli::<8>(da));
    let sa_inv = xor_(sa0, set1(0xff));
    let body = sat_add(scale_rgb(d, sa_inv), and_(s, set1(0x00ffffff)));
    or_(slli::<24>(da), body)
}
#[inline(always)]
unsafe fn table_alpha(d: V, s: V, addr: V, table: *const u16) -> V {
    let v = lookup16(table, addr);
    let sopa = and_(v, set1(0xff));
    or_(lerp_rgb(d, s, sopa), slli::<16>(and_(v, set1(0xff00))))
}
#[inline(always)]
unsafe fn sub_raw(d: V, s: V) -> V {
    let mut tmp = and_(
        add(and_(s, d), and_(srli::<1>(xor_(s, d)), set1(0x7f7f7f7f))),
        set1(0x80808080),
    );
    tmp = sub(slli::<1>(tmp), srli::<7>(tmp));
    and_(sub(add(s, d), tmp), tmp)
}
#[inline(always)]
unsafe fn mul_raw(d: V, s: V) -> V {
    let t1 = and_(
        mul(and_(d, set1(0xff)), and_(s, set1(0xff))),
        set1(0xff00),
    );
    let t2 = and_(
        mul(srli::<8>(and_(d, set1(0xff00))), and_(s, set1(0xff00))),
        set1(0xff0000),
    );
    let t3 = and_(
        mul(srli::<16>(and_(d, set1(0xff0000))), and_(s, set1(0xff0000))),
        set1(0xff000000),
    );
    let tmp = or_(or_(t1, t2), t3);
    or_(srli::<8>(tmp), alpha_mask(d))
}

// ---------------------------------------------------------------------------
// Row blend operations (one entry per scalar `apply_pixel` fast path)
// ---------------------------------------------------------------------------

#[inline(always)]
unsafe fn copy_color_vec(d: V, s: V, _opa: V) -> V {
    or_(alpha_mask(d), and_(s, set1(0x00ffffff)))
}
#[inline(always)]
unsafe fn copy_opaque_vec(_d: V, s: V, _opa: V) -> V {
    or_(s, set1(0xff000000))
}
#[inline(always)]
unsafe fn const_alpha_vec(d: V, s: V, opa: V) -> V {
    lerp_rgb(d, s, opa)
}
#[inline(always)]
unsafe fn const_alpha_a_vec(d: V, s: V, opa: V) -> V {
    let s2 = or_(and_(s, set1(0x00ffffff)), slli::<24>(opa));
    premul_aa(d, s2)
}
#[inline(always)]
unsafe fn alpha_full_vec(d: V, s: V, _opa: V) -> V {
    or_(lerp_rgb(d, s, ch_a(s)), alpha_mask(d))
}
#[inline(always)]
unsafe fn alpha_opa_vec(d: V, s: V, opa: V) -> V {
    let a = srli::<8>(mul(ch_a(s), opa));
    or_(lerp_rgb(d, s, a), alpha_mask(d))
}
#[inline(always)]
unsafe fn table_src_vec(d: V, s: V, _opa: V, table: *const u16) -> V {
    let addr = or_(slli::<8>(ch_a(s)), ch_a(d));
    table_alpha(d, s, addr, table)
}
#[inline(always)]
unsafe fn table_src_opa_vec(d: V, s: V, opa: V, table: *const u16) -> V {
    let addr = or_(and_(mul(ch_a(s), opa), set1(0xff00)), ch_a(d));
    table_alpha(d, s, addr, table)
}
#[inline(always)]
unsafe fn table_const_vec(d: V, s: V, opa: V, table: *const u16) -> V {
    let addr = or_(and_(slli::<8>(opa), set1(0xff00)), ch_a(d));
    table_alpha(d, s, addr, table)
}
#[inline(always)]
unsafe fn additive_alpha_full_vec(d: V, s: V, _opa: V) -> V {
    let r = premul_na(d, s);
    or_(and_(r, set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn additive_alpha_opa_vec(d: V, s: V, opa: V) -> V {
    let r = premul_na(d, scale_all(s, opa));
    or_(and_(r, set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn additive_alpha_a_full_vec(d: V, s: V, _opa: V) -> V {
    premul_aa(d, s)
}
#[inline(always)]
unsafe fn additive_alpha_a_opa_vec(d: V, s: V, opa: V) -> V {
    premul_aa(d, scale_all(s, opa))
}
#[inline(always)]
unsafe fn alpha_premul_full_vec(d: V, s: V, _opa: V) -> V {
    premul_aa(d, alpha_to_premul(s))
}
#[inline(always)]
unsafe fn alpha_premul_opa_vec(d: V, s: V, opa: V) -> V {
    let s2 = or_(
        and_(s, set1(0x00ffffff)),
        slli::<24>(srli::<8>(mul(ch_a(s), opa))),
    );
    premul_aa(d, alpha_to_premul(s2))
}
#[inline(always)]
unsafe fn add_full_vec(d: V, s: V, _opa: V) -> V {
    or_(and_(sat_add(d, s), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn add_opa_vec(d: V, s: V, opa: V) -> V {
    let r = sat_add(d, scale_rgb(s, opa));
    or_(and_(r, set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn sub_full_vec(d: V, s: V, _opa: V) -> V {
    or_(and_(sub_raw(d, s), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn sub_opa_vec(d: V, s: V, opa: V) -> V {
    let s2 = not_(scale_rgb(not_(s), opa));
    or_(and_(sub_raw(d, s2), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn mul_full_vec(d: V, s: V, _opa: V) -> V {
    or_(and_(mul_raw(d, s), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn mul_opa_vec(d: V, s: V, opa: V) -> V {
    let s2 = not_(scale_rgb(not_(s), opa));
    or_(and_(mul_raw(d, s2), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn screen_channels(nd: V, ns: V) -> V {
    let r = sub(set1(255), srli::<8>(mul(ch_r(nd), ch_r(ns))));
    let g = sub(set1(255), srli::<8>(mul(ch_g(nd), ch_g(ns))));
    let b = sub(set1(255), srli::<8>(mul(ch_b(nd), ch_b(ns))));
    pack_rgb(r, g, b)
}
#[inline(always)]
unsafe fn screen_full_vec(d: V, s: V, _opa: V) -> V {
    let r = screen_channels(not_(d), not_(s));
    or_(r, alpha_mask(d))
}
#[inline(always)]
unsafe fn screen_opa_vec(d: V, s: V, opa: V) -> V {
    let ns = not_(scale_rgb(s, opa));
    let r = screen_channels(not_(d), ns);
    or_(r, alpha_mask(d))
}
#[inline(always)]
unsafe fn darken_min(d: V, s: V) -> V {
    let m_src = not_(s);
    let mut tmp = and_(
        add(and_(m_src, d), and_(srli::<1>(xor_(m_src, d)), set1(0x7f7f7f7f))),
        set1(0x80808080),
    );
    tmp = sub(slli::<1>(tmp), srli::<7>(tmp));
    xor_(d, and_(xor_(d, s), tmp))
}
#[inline(always)]
unsafe fn lighten_max(d: V, s: V) -> V {
    let m_dest = not_(d);
    let mut tmp = and_(
        add(and_(s, m_dest), and_(srli::<1>(xor_(s, m_dest)), set1(0x7f7f7f7f))),
        set1(0x80808080),
    );
    tmp = sub(slli::<1>(tmp), srli::<7>(tmp));
    xor_(d, and_(xor_(d, s), tmp))
}
#[inline(always)]
unsafe fn darken_full_vec(d: V, s: V, _opa: V) -> V {
    or_(and_(darken_min(d, s), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn darken_opa_vec(d: V, s: V, opa: V) -> V {
    or_(lerp_rgb(d, darken_min(d, s), opa), alpha_mask(d))
}
#[inline(always)]
unsafe fn lighten_full_vec(d: V, s: V, _opa: V) -> V {
    or_(and_(lighten_max(d, s), set1(0x00ffffff)), alpha_mask(d))
}
#[inline(always)]
unsafe fn lighten_opa_vec(d: V, s: V, opa: V) -> V {
    or_(lerp_rgb(d, lighten_max(d, s), opa), alpha_mask(d))
}

row_entry!(row_copy_color, copy_color_vec);
row_entry!(row_copy_opaque, copy_opaque_vec);
row_entry!(row_const_alpha, const_alpha_vec);
row_entry!(row_const_alpha_a, const_alpha_a_vec);
row_entry!(row_alpha_full, alpha_full_vec);
row_entry!(row_alpha_opa, alpha_opa_vec);
row_table_entry!(row_table_src, table_src_vec);
row_table_entry!(row_table_src_opa, table_src_opa_vec);
row_table_entry!(row_table_const, table_const_vec);
row_entry!(row_additive_alpha_full, additive_alpha_full_vec);
row_entry!(row_additive_alpha_opa, additive_alpha_opa_vec);
row_entry!(row_additive_alpha_a_full, additive_alpha_a_full_vec);
row_entry!(row_additive_alpha_a_opa, additive_alpha_a_opa_vec);
row_entry!(row_alpha_premul_full, alpha_premul_full_vec);
row_entry!(row_alpha_premul_opa, alpha_premul_opa_vec);
row_entry!(row_add_full, add_full_vec);
row_entry!(row_add_opa, add_opa_vec);
row_entry!(row_sub_full, sub_full_vec);
row_entry!(row_sub_opa, sub_opa_vec);
row_entry!(row_mul_full, mul_full_vec);
row_entry!(row_mul_opa, mul_opa_vec);
row_entry!(row_screen_full, screen_full_vec);
row_entry!(row_screen_opa, screen_opa_vec);
row_entry!(row_darken_full, darken_full_vec);
row_entry!(row_darken_opa, darken_opa_vec);
row_entry!(row_lighten_full, lighten_full_vec);
row_entry!(row_lighten_opa, lighten_opa_vec);

stretch_entry!(stretch_copy_color, copy_color_vec);
stretch_entry!(stretch_copy_opaque, copy_opaque_vec);
stretch_entry!(stretch_const_alpha, const_alpha_vec);
stretch_entry!(stretch_const_alpha_a, const_alpha_a_vec);
stretch_entry!(stretch_alpha_full, alpha_full_vec);
stretch_entry!(stretch_alpha_opa, alpha_opa_vec);
stretch_table_entry!(stretch_table_src, table_src_vec);
stretch_table_entry!(stretch_table_src_opa, table_src_opa_vec);
stretch_table_entry!(stretch_table_const, table_const_vec);
stretch_entry!(stretch_additive_alpha_full, additive_alpha_full_vec);
stretch_entry!(stretch_additive_alpha_opa, additive_alpha_opa_vec);
stretch_entry!(stretch_additive_alpha_a_full, additive_alpha_a_full_vec);
stretch_entry!(stretch_additive_alpha_a_opa, additive_alpha_a_opa_vec);
stretch_entry!(stretch_alpha_premul_full, alpha_premul_full_vec);
stretch_entry!(stretch_alpha_premul_opa, alpha_premul_opa_vec);
stretch_entry!(stretch_add_full, add_full_vec);
stretch_entry!(stretch_add_opa, add_opa_vec);
stretch_entry!(stretch_sub_full, sub_full_vec);
stretch_entry!(stretch_sub_opa, sub_opa_vec);
stretch_entry!(stretch_mul_full, mul_full_vec);
stretch_entry!(stretch_mul_opa, mul_opa_vec);
stretch_entry!(stretch_screen_full, screen_full_vec);
stretch_entry!(stretch_screen_opa, screen_opa_vec);
stretch_entry!(stretch_darken_full, darken_full_vec);
stretch_entry!(stretch_darken_opa, darken_opa_vec);
stretch_entry!(stretch_lighten_full, lighten_full_vec);
stretch_entry!(stretch_lighten_opa, lighten_opa_vec);

affine_entry!(affine_copy_color, copy_color_vec);
affine_entry!(affine_copy_opaque, copy_opaque_vec);
affine_entry!(affine_const_alpha, const_alpha_vec);
affine_entry!(affine_const_alpha_a, const_alpha_a_vec);
affine_entry!(affine_alpha_full, alpha_full_vec);
affine_entry!(affine_alpha_opa, alpha_opa_vec);
affine_table_entry!(affine_table_src, table_src_vec);
affine_table_entry!(affine_table_src_opa, table_src_opa_vec);
affine_table_entry!(affine_table_const, table_const_vec);
affine_entry!(affine_additive_alpha_full, additive_alpha_full_vec);
affine_entry!(affine_additive_alpha_opa, additive_alpha_opa_vec);
affine_entry!(affine_additive_alpha_a_full, additive_alpha_a_full_vec);
affine_entry!(affine_additive_alpha_a_opa, additive_alpha_a_opa_vec);
affine_entry!(affine_alpha_premul_full, alpha_premul_full_vec);
affine_entry!(affine_alpha_premul_opa, alpha_premul_opa_vec);
affine_entry!(affine_add_full, add_full_vec);
affine_entry!(affine_add_opa, add_opa_vec);
affine_entry!(affine_sub_full, sub_full_vec);
affine_entry!(affine_sub_opa, sub_opa_vec);
affine_entry!(affine_mul_full, mul_full_vec);
affine_entry!(affine_mul_opa, mul_opa_vec);
affine_entry!(affine_screen_full, screen_full_vec);
affine_entry!(affine_screen_opa, screen_opa_vec);
affine_entry!(affine_darken_full, darken_full_vec);
affine_entry!(affine_darken_opa, darken_opa_vec);
affine_entry!(affine_lighten_full, lighten_full_vec);
affine_entry!(affine_lighten_opa, lighten_opa_vec);

// ---------------------------------------------------------------------------
// Fill kernels
// ---------------------------------------------------------------------------

simd_entry! {
    pub unsafe fn fill_argb(dest: *mut u32, len: usize, value: u32) {
        let v = set1(value);
        let mut i = 0usize;
        while i + LANES <= len {
            store(dest.add(i), v);
            i += LANES;
        }
    }
}

simd_entry! {
    pub unsafe fn fill_color(dest: *mut u32, len: usize, color: u32) {
        let cv = and_(set1(color), set1(0x00ffffff));
        let am = set1(0xff000000);
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            store(dest.add(i), or_(and_(d, am), cv));
            i += LANES;
        }
    }
}

simd_entry! {
    pub unsafe fn fill_mask(dest: *mut u32, len: usize, value: u32) {
        let av = set1((value & 0xff) << 24);
        let cm = set1(0x00ffffff);
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            store(dest.add(i), or_(and_(d, cm), av));
            i += LANES;
        }
    }
}

simd_entry! {
    pub unsafe fn remove_const_opacity(dest: *mut u32, len: usize, keep: u32) {
        let keep_v = set1(keep & 0xff);
        let cm = set1(0x00ffffff);
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            let a = slli::<24>(srli::<8>(mul(ch_a(d), keep_v)));
            store(dest.add(i), or_(and_(d, cm), a));
            i += LANES;
        }
    }
}

simd_entry! {
    pub unsafe fn const_color_alpha_blend(dest: *mut u32, len: usize, color: u32, opa: u32) {
        let opa_ = opa & 0xff;
        let iopa = 255 - opa_;
        let c = color & 0x00ffffff;
        let c_rb = (c & 0x00ff00ff) * opa_;
        let c_g = (c & 0x0000ff00) * opa_;
        let iopa_v = set1(iopa);
        let crb_v = set1(c_rb);
        let cg_v = set1(c_g);
        let m_rb = set1(0x00ff00ff);
        let m_g = set1(0x0000ff00);
        let m_a = set1(0xff000000);
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            let rb = and_(srli::<8>(add(mul(and_(d, m_rb), iopa_v), crb_v)), m_rb);
            let g = and_(srli::<8>(add(mul(and_(d, m_g), iopa_v), cg_v)), m_g);
            store(dest.add(i), add(and_(d, m_a), add(rb, g)));
            i += LANES;
        }
    }
}

simd_entry! {
    pub unsafe fn const_color_alpha_blend_d(dest: *mut u32, len: usize, color: u32, opa: u32) {
        let opa_ = opa & 0xff;
        let iopa = 255 - opa_;
        let opa_off = set1(opa_ << 8);
        let iopa_v = set1(iopa);
        let color_v = set1(color & 0x00ffffff);
        let m_ff = set1(0xff);
        let m_rgb = set1(0x00ffffff);
        let m255 = set1(255);
        let table = crate::render::layer_blend::blend_table_ptr();
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            let dopa = ch_a(d);
            let v = lookup16(table, add(opa_off, dopa));
            let alpha = and_(v, m_ff);
            let rgb = lerp_rgb(d, color_v, alpha);
            let neg = srli::<8>(mul(sub(m255, dopa), iopa_v));
            let out_a = sub(m255, neg);
            store(dest.add(i), or_(and_(rgb, m_rgb), slli::<24>(out_a)));
            i += LANES;
        }
    }
}

#[inline(always)]
fn sc_mul_color(color: u32, fac: u32) -> u32 {
    (((color & 0x00ff00).wrapping_mul(fac) & 0x00ff0000)
        .wrapping_add((color & 0xff00ff).wrapping_mul(fac) & 0xff00ff00))
        >> 8
}

simd_entry! {
    pub unsafe fn const_color_alpha_blend_a(dest: *mut u32, len: usize, color: u32, opa: u32) {
        let opa_ = opa & 0xff;
        let sopa_v = set1(opa_);
        let iopa_v = set1(opa_ ^ 0xff);
        let cp_v = set1(sc_mul_color(color & 0x00ffffff, opa_));
        let mut i = 0usize;
        while i + LANES <= len {
            let d = load(dest.add(i));
            let dopa = ch_a(d);
            let mut da = sub(add(dopa, sopa_v), srli::<8>(mul(dopa, sopa_v)));
            da = sub(da, srli::<8>(da));
            let body = sat_add(scale_rgb(d, iopa_v), cp_v);
            store(dest.add(i), or_(slli::<24>(da), body));
            i += LANES;
        }
    }
}

// Kernel table in `KernelOp` order (shared by AVX2 / NEON backends).
macro_rules! build_kernels {
    ($lanes:expr) => {
        super::Kernels {
            lanes: $lanes,
            row: [
                row_copy_color,
                row_copy_opaque,
                row_const_alpha,
                row_const_alpha_a,
                row_alpha_full,
                row_alpha_opa,
                row_table_src,
                row_table_src_opa,
                row_table_const,
                row_additive_alpha_full,
                row_additive_alpha_opa,
                row_additive_alpha_a_full,
                row_additive_alpha_a_opa,
                row_alpha_premul_full,
                row_alpha_premul_opa,
                row_add_full,
                row_add_opa,
                row_sub_full,
                row_sub_opa,
                row_mul_full,
                row_mul_opa,
                row_screen_full,
                row_screen_opa,
                row_darken_full,
                row_darken_opa,
                row_lighten_full,
                row_lighten_opa,
            ],
            stretch: [
                stretch_copy_color,
                stretch_copy_opaque,
                stretch_const_alpha,
                stretch_const_alpha_a,
                stretch_alpha_full,
                stretch_alpha_opa,
                stretch_table_src,
                stretch_table_src_opa,
                stretch_table_const,
                stretch_additive_alpha_full,
                stretch_additive_alpha_opa,
                stretch_additive_alpha_a_full,
                stretch_additive_alpha_a_opa,
                stretch_alpha_premul_full,
                stretch_alpha_premul_opa,
                stretch_add_full,
                stretch_add_opa,
                stretch_sub_full,
                stretch_sub_opa,
                stretch_mul_full,
                stretch_mul_opa,
                stretch_screen_full,
                stretch_screen_opa,
                stretch_darken_full,
                stretch_darken_opa,
                stretch_lighten_full,
                stretch_lighten_opa,
            ],
            affine: [
                affine_copy_color,
                affine_copy_opaque,
                affine_const_alpha,
                affine_const_alpha_a,
                affine_alpha_full,
                affine_alpha_opa,
                affine_table_src,
                affine_table_src_opa,
                affine_table_const,
                affine_additive_alpha_full,
                affine_additive_alpha_opa,
                affine_additive_alpha_a_full,
                affine_additive_alpha_a_opa,
                affine_alpha_premul_full,
                affine_alpha_premul_opa,
                affine_add_full,
                affine_add_opa,
                affine_sub_full,
                affine_sub_opa,
                affine_mul_full,
                affine_mul_opa,
                affine_screen_full,
                affine_screen_opa,
                affine_darken_full,
                affine_darken_opa,
                affine_lighten_full,
                affine_lighten_opa,
            ],
            fill_argb,
            fill_color,
            fill_mask,
            remove_const_opacity,
            const_color_alpha_blend,
            const_color_alpha_blend_d,
            const_color_alpha_blend_a,
        }
    };
}
