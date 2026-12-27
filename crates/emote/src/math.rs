//! Shared E-mote math helpers: easing, tweens and the small vector types used
//! by the physics simulation and the emote runtime transform chain.
//! Ported from `engine/common/emote/emote_math.h`.
#![allow(non_snake_case)]

use std::ops::{Add, AddAssign, Mul, Sub};

/// E-mote parameter tick: `division * clamp01((value - begin) / (end - begin))`.
pub fn emote_parameter_tick(value: f32, begin: f32, end: f32, division: f32) -> f32 {
    if !value.is_finite() || begin == end {
        return 0.0;
    }
    division * ((value - begin) / (end - begin)).clamp(0.0, 1.0)
}

/// C++ name alias.
pub fn emoteParameterTick(value: f32, begin: f32, end: f32, division: f32) -> f32 {
    emote_parameter_tick(value, begin, end, division)
}

/// E-mote control times and the physics coefficients are expressed in 60 Hz frames.
pub fn emote_ease(t: f64, easing: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let exponent = if easing >= 0.0 {
        1.0 + easing
    } else {
        1.0 / (1.0 - easing)
    };
    t.powf(exponent)
}

/// C++ name alias.
pub fn emoteEase(t: f64, easing: f64) -> f64 {
    emote_ease(t, easing)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EmoteTween {
    pub from: f64,
    pub to: f64,
    pub start: f64,
    pub duration: f64,
    pub easing: f64,
}

impl EmoteTween {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn value(&self, tick: f64) -> f64 {
        if self.duration > 0.0 {
            self.from
                + (self.to - self.from)
                    * emote_ease((tick - self.start) / self.duration, self.easing)
        } else {
            self.to
        }
    }
    pub fn set(&mut self, current: f64, target: f64, tick: f64, time: f64, ease: f64) {
        self.from = current;
        self.to = target;
        self.start = tick;
        self.duration = if time.is_finite() {
            time.max(0.0)
        } else {
            0.0
        };
        self.easing = ease;
    }
    pub fn done(&self, tick: f64) -> bool {
        tick >= self.start + self.duration
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vector3 {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    pub fn zero() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }
    }
    pub fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    pub fn normalized(&self) -> Self {
        let m = self.magnitude();
        if m > 0.0 {
            *self / m
        } else {
            *self
        }
    }
}

impl Add for Vector3 {
    type Output = Vector3;
    fn add(self, b: Vector3) -> Vector3 {
        Vector3::new(self.x + b.x, self.y + b.y, self.z + b.z)
    }
}

impl Sub for Vector3 {
    type Output = Vector3;
    fn sub(self, b: Vector3) -> Vector3 {
        Vector3::new(self.x - b.x, self.y - b.y, self.z - b.z)
    }
}

impl Mul<f64> for Vector3 {
    type Output = Vector3;
    fn mul(self, s: f64) -> Vector3 {
        Vector3::new(self.x * s, self.y * s, self.z * s)
    }
}

impl std::ops::Div<f64> for Vector3 {
    type Output = Vector3;
    fn div(self, s: f64) -> Vector3 {
        Vector3::new(self.x / s, self.y / s, self.z / s)
    }
}

/// Small float 4-component vector for the emote runtime transform chain.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vector4 {
    pub fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }
    pub fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }
}

impl Add for Vector4 {
    type Output = Vector4;
    fn add(self, b: Vector4) -> Vector4 {
        Vector4::new(self.x + b.x, self.y + b.y, self.z + b.z, self.w + b.w)
    }
}

impl Sub for Vector4 {
    type Output = Vector4;
    fn sub(self, b: Vector4) -> Vector4 {
        Vector4::new(self.x - b.x, self.y - b.y, self.z - b.z, self.w - b.w)
    }
}

impl AddAssign for Vector4 {
    fn add_assign(&mut self, b: Vector4) {
        self.x += b.x;
        self.y += b.y;
        self.z += b.z;
        self.w += b.w;
    }
}

/// Column-major 4x4 matrix (`m[col * 4 + row]`, same layout as GLM's mat4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix4 {
    pub m: [f32; 16],
}

impl Default for Matrix4 {
    fn default() -> Self {
        Self::identity()
    }
}

impl Matrix4 {
    pub fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        }
    }
    /// Column-major constructor: `c0` is the first column, etc.
    pub fn from_cols(c0: [f32; 4], c1: [f32; 4], c2: [f32; 4], c3: [f32; 4]) -> Self {
        Self {
            m: [
                c0[0], c0[1], c0[2], c0[3], c1[0], c1[1], c1[2], c1[3], c2[0], c2[1], c2[2],
                c2[3], c3[0], c3[1], c3[2], c3[3],
            ],
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn from_values(
        c0x: f32,
        c0y: f32,
        c0z: f32,
        c0w: f32,
        c1x: f32,
        c1y: f32,
        c1z: f32,
        c1w: f32,
        c2x: f32,
        c2y: f32,
        c2z: f32,
        c2w: f32,
        c3x: f32,
        c3y: f32,
        c3z: f32,
        c3w: f32,
    ) -> Self {
        Self::from_cols(
            [c0x, c0y, c0z, c0w],
            [c1x, c1y, c1z, c1w],
            [c2x, c2y, c2z, c2w],
            [c3x, c3y, c3z, c3w],
        )
    }
    /// Column accessor: `col(0)` is the first column (4 floats).
    pub fn col(&self, col: usize) -> [f32; 4] {
        let b = col * 4;
        [self.m[b], self.m[b + 1], self.m[b + 2], self.m[b + 3]]
    }
    pub fn set_col(&mut self, col: usize, v: [f32; 4]) {
        let b = col * 4;
        self.m[b..b + 4].copy_from_slice(&v);
    }
    /// Element accessor `[col][row]`.
    pub fn at(&self, col: usize, row: usize) -> f32 {
        self.m[col * 4 + row]
    }
    pub fn set(&mut self, col: usize, row: usize, value: f32) {
        self.m[col * 4 + row] = value;
    }
    pub fn mul_mat4(&self, b: &Matrix4) -> Matrix4 {
        let mut r = Matrix4 {
            m: [0.0; 16],
        };
        for col in 0..4 {
            for row in 0..4 {
                r.m[col * 4 + row] = self.m[row] * b.m[col * 4 + 0]
                    + self.m[4 + row] * b.m[col * 4 + 1]
                    + self.m[8 + row] * b.m[col * 4 + 2]
                    + self.m[12 + row] * b.m[col * 4 + 3];
            }
        }
        r
    }
    pub fn mul_vec4(&self, v: &Vector4) -> Vector4 {
        Vector4 {
            x: self.m[0] * v.x + self.m[4] * v.y + self.m[8] * v.z + self.m[12] * v.w,
            y: self.m[1] * v.x + self.m[5] * v.y + self.m[9] * v.z + self.m[13] * v.w,
            z: self.m[2] * v.x + self.m[6] * v.y + self.m[10] * v.z + self.m[14] * v.w,
            w: self.m[3] * v.x + self.m[7] * v.y + self.m[11] * v.z + self.m[15] * v.w,
        }
    }
}

impl Mul for Matrix4 {
    type Output = Matrix4;
    fn mul(self, b: Matrix4) -> Matrix4 {
        self.mul_mat4(&b)
    }
}

impl Mul<&Matrix4> for &Matrix4 {
    type Output = Matrix4;
    fn mul(self, b: &Matrix4) -> Matrix4 {
        self.mul_mat4(b)
    }
}

impl Mul<Vector4> for Matrix4 {
    type Output = Vector4;
    fn mul(self, v: Vector4) -> Vector4 {
        self.mul_vec4(&v)
    }
}

impl Mul<Vector4> for &Matrix4 {
    type Output = Vector4;
    fn mul(self, v: Vector4) -> Vector4 {
        self.mul_vec4(&v)
    }
}

pub fn emote_radians(degrees: f32) -> f32 {
    degrees * (3.14159265358979323846264338327950288_f64 / 180.0) as f32
}

pub fn emote_degrees(radians: f32) -> f32 {
    radians * (180.0 / 3.14159265358979323846264338327950288_f64) as f32
}

/// Builds a translation matrix and multiplies it with `m` (T * m, GLM's
/// `translate(m, v)` convention).
pub fn emote_translate(m: &Matrix4, x: f32, y: f32, z: f32) -> Matrix4 {
    let mut r = *m;
    r.m[3 * 4 + 0] = m.m[0] * x + m.m[4] * y + m.m[8] * z + m.m[12];
    r.m[3 * 4 + 1] = m.m[1] * x + m.m[5] * y + m.m[9] * z + m.m[13];
    r.m[3 * 4 + 2] = m.m[2] * x + m.m[6] * y + m.m[10] * z + m.m[14];
    r.m[3 * 4 + 3] = m.m[3] * x + m.m[7] * y + m.m[11] * z + m.m[15];
    r
}

/// Builds a scale matrix and multiplies it with `m` (S * m, GLM's `scale(m, v)`).
pub fn emote_scale(m: &Matrix4, x: f32, y: f32, z: f32) -> Matrix4 {
    let mut r = *m;
    for row in 0..4 {
        r.m[0 * 4 + row] = m.m[0 * 4 + row] * x;
        r.m[1 * 4 + row] = m.m[1 * 4 + row] * y;
        r.m[2 * 4 + row] = m.m[2 * 4 + row] * z;
    }
    r
}

/// Rotation about +Z for an angle in degrees (the mesh transform's unit).
pub fn emote_rotate_z(degrees: f32) -> Matrix4 {
    let r = emote_radians(degrees);
    let c = r.cos();
    let s = r.sin();
    Matrix4::from_cols([c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0])
}

/// Orthographic projection matrix (GLM's ortho formula, reversed-z safe).
pub fn emote_ortho(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    z_near: f32,
    z_far: f32,
) -> Matrix4 {
    let rl = right - left;
    let tb = top - bottom;
    let f_n = z_far - z_near;
    let mut m = Matrix4::identity();
    m.m[0 * 4 + 0] = 2.0 / rl;
    m.m[1 * 4 + 1] = 2.0 / tb;
    m.m[2 * 4 + 2] = -2.0 / f_n;
    m.m[3 * 4 + 0] = -(right + left) / rl;
    m.m[3 * 4 + 1] = -(top + bottom) / tb;
    m.m[3 * 4 + 2] = -(z_far + z_near) / f_n;
    m
}

/// Column-major 16-float copy (GLM's `make_mat4`).
pub fn emote_make_mat4(v: &[f32; 16]) -> Matrix4 {
    Matrix4 { m: *v }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_vector_roundup() {
        let t = emote_translate(&Matrix4::identity(), 3.0, 4.0, 0.0);
        let v = t * Vector4::new(1.0, 2.0, 0.0, 1.0);
        assert_eq!((v.x, v.y), (4.0, 6.0));
        assert!((emote_radians(180.0) - std::f32::consts::PI).abs() < 1e-6);
    }

    #[test]
    fn tween_basics() {
        let mut tw = EmoteTween::new();
        tw.set(0.0, 10.0, 0.0, 10.0, 0.0);
        assert!((tw.value(5.0) - 5.0).abs() < 1e-9);
        assert!(tw.done(10.0));
    }
}
