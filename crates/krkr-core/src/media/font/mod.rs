//! Fonts: lazy glyph outlining/rasterisation (`ab_glyph`) and installed system
//! font discovery.

pub mod prerender;
pub mod system;

use ab_glyph::{Font as _, FontVec, Glyph, PxScale};

use ttf_parser::Face as RawFace;

/// Built-in fallback font, mirroring the reference engine's embedded
/// `DroidSansFallback.ttf` resource (`Res/DroidSansFallback.ttf`).
pub const DEFAULT_FONT_DATA: &[u8] = include_bytes!("../../../resources/DroidSansFallback.ttf");

/// Owned font face with layout metrics matching the previous fontdue scale
/// convention (`px` = pixels per em).
pub struct Font {
    inner: FontVec,
    units_per_em: f32,
    units_per_em_i: i32,
    ascender_units: i32,
    height_unscaled: f32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct OutlineBounds {
    pub xmin: f32,
    pub ymin: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Metrics {
    pub xmin: i32,
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub advance_width: f32,
    pub advance_height: f32,
    pub bounds: OutlineBounds,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub new_line_size: f32,
}

fn fract(value: f32) -> f32 {
    value - value.trunc()
}

fn is_negative(value: f32) -> bool {
    value.to_bits() >= 0x8000_0000
}

impl Font {
    fn parse(data: Vec<u8>, collection_index: u32) -> Option<Self> {
        let (ascender_units, units_per_em_i) = match RawFace::parse(&data, collection_index) {
            Ok(face) => (face.ascender() as i32, face.units_per_em() as i32),
            Err(_) => (0, 0),
        };
        let inner = FontVec::try_from_vec_and_index(data, collection_index).ok()?;
        let units_per_em = inner.units_per_em().unwrap_or(1000.0).max(1.0);
        let height_unscaled = (inner.ascent_unscaled() - inner.descent_unscaled()).max(1.0);
        Some(Font {
            inner,
            units_per_em,
            units_per_em_i: if units_per_em_i > 0 { units_per_em_i } else { units_per_em as i32 },
            ascender_units,
            height_unscaled,
        })
    }

    fn scale_factor(&self, px: f32) -> f32 {
        px / self.units_per_em
    }

    fn ab_scale(&self, px: f32) -> PxScale {
        let s = self.scale_factor(px) * self.height_unscaled;
        PxScale { x: s, y: s }
    }

    fn outline_bounds(&self, id: ab_glyph::GlyphId, sf: f32) -> Option<OutlineBounds> {
        let o = self.inner.outline(id)?;
        // ab_glyph stores outline bounds in y-down order (min.y = top,
        // max.y = bottom); normalise to the fontdue y-up convention.
        Some(OutlineBounds {
            xmin: o.bounds.min.x * sf,
            ymin: o.bounds.max.y * sf,
            width: (o.bounds.max.x - o.bounds.min.x) * sf,
            height: (o.bounds.min.y - o.bounds.max.y) * sf,
        })
    }

    /// True when the font maps `ch` to a real glyph (not `.notdef`).
    pub fn has_glyph(&self, ch: char) -> bool {
        self.inner.glyph_id(ch).0 != 0
    }

    /// Horizontal advance in pixels for layout-only queries (no outline
    /// loading, unlike [metrics]).
    #[inline]
    pub fn advance_px(&self, ch: char, px: f32, bold: bool) -> i64 {
        if px <= 0.0 {
            return 0;
        }
        let id = self.inner.glyph_id(ch);
        let adv = self.inner.h_advance_unscaled(id) * self.scale_factor(px);
        let mut adv = (adv as f64 * 64.0).round() as i64;
        if bold {
            let xstr = ((px as f64 * 64.0).round() as i64) / 24;
            adv += xstr;
        }
        (adv + 32) >> 6
    }

    #[inline]
    pub fn advance_width(&self, ch: char, px: f32) -> f32 {
        if px <= 0.0 {
            return 0.0;
        }
        let id = self.inner.glyph_id(ch);
        self.inner.h_advance_unscaled(id) * self.scale_factor(px)
    }

    pub fn metrics(&self, ch: char, px: f32) -> Metrics {
        if px <= 0.0 {
            return Metrics::default();
        }
        let sf = self.scale_factor(px);
        let id = self.inner.glyph_id(ch);
        let advance_width = self.inner.h_advance_unscaled(id) * sf;
        let advance_height = self.inner.v_advance_unscaled(id) * sf;
        let bounds = self.outline_bounds(id, sf).unwrap_or_default();
        let mut offset_x = fract(bounds.xmin);
        let mut offset_y = fract(1.0 - fract(bounds.height) - fract(bounds.ymin));
        if is_negative(offset_x) {
            offset_x += 1.0;
        }
        if is_negative(offset_y) {
            offset_y += 1.0;
        }
        Metrics {
            xmin: bounds.xmin.floor() as i32,
            ymin: bounds.ymin.floor() as i32,
            width: ((bounds.width + offset_x).ceil().max(0.0)) as usize,
            height: ((bounds.height + offset_y).ceil().max(0.0)) as usize,
            advance_width,
            advance_height,
            bounds,
        }
    }

    pub fn rasterize(&self, ch: char, px: f32) -> (Metrics, Vec<u8>) {
        if px <= 0.0 {
            return (Metrics::default(), Vec::new());
        }
        let sf = self.scale_factor(px);
        let id = self.inner.glyph_id(ch);
        let advance_width = self.inner.h_advance_unscaled(id) * sf;
        let advance_height = self.inner.v_advance_unscaled(id) * sf;
        let bounds = self.outline_bounds(id, sf).unwrap_or_default();
        let glyph = Glyph {
            id,
            scale: self.ab_scale(px),
            position: ab_glyph::point(0.0, 0.0),
        };
        let Some(outlined) = self.inner.outline_glyph(glyph) else {
            return (
                Metrics {
                    advance_width,
                    advance_height,
                    bounds,
                    ..Metrics::default()
                },
                Vec::new(),
            );
        };
        let pb = outlined.px_bounds();
        let w = pb.width().max(0.0) as usize;
        let h = pb.height().max(0.0) as usize;
        let mut cov = vec![0u8; w * h];
        if w > 0 && h > 0 {
            outlined.draw(|x, y, c| {
                if let Some(slot) = cov.get_mut(y as usize * w + x as usize) {
                    *slot = (c * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            });
        }
        let metrics = Metrics {
            xmin: pb.min.x as i32,
            ymin: -(pb.max.y as i32),
            width: w,
            height: h,
            advance_width,
            advance_height,
            bounds,
        };
        (metrics, cov)
    }

    /// Ascent in pixels for a pixel size (`ppem`), mirroring FreeType's
    /// `FT_Face->ascender * y_ppem / units_per_EM` integer division used by
    /// `FreeTypeFontRasterizer::GetAscentHeight`.
    pub fn ascent_height_px(&self, ppem: i32) -> i64 {
        (self.ascender_units as i64) * (ppem as i64) / (self.units_per_em_i.max(1) as i64)
    }

    pub fn horizontal_line_metrics(&self, px: f32) -> Option<LineMetrics> {
        if px <= 0.0 {
            return None;
        }
        let sf = self.scale_factor(px);
        let ascent = self.inner.ascent_unscaled() * sf;
        let descent = self.inner.descent_unscaled() * sf;
        let line_gap = self.inner.line_gap_unscaled() * sf;
        Some(LineMetrics {
            ascent,
            descent,
            line_gap,
            new_line_size: ascent - descent + line_gap,
        })
    }
}

pub struct LoadedFont {
    pub face: String,
    pub names: Vec<String>,
    pub font: Font,
}

fn font_face_name(data: &[u8], index: u32) -> String {
    if let Ok(face) = RawFace::parse(data, index) {
        for name_id in [4u16, 1u16, 16u16] {
            for name in face.names() {
                if name.name_id == name_id {
                    if let Some(s) = name.to_string() {
                        let s = s.trim().trim_matches('\0').to_string();
                        if !s.is_empty() {
                            return s;
                        }
                    }
                }
            }
        }
    }
    "sans-serif".to_string()
}

/// Family/full names registered for a face, mirroring the reference font
/// enumeration (localized family names plus the English family name).
fn font_registered_names(data: &[u8], index: u32, face: &str) -> Vec<String> {
    let mut names = vec![face.to_string()];
    if let Ok(raw) = RawFace::parse(data, index) {
        for name in raw.names() {
            if name.name_id != 4 && name.name_id != 1 && name.name_id != 16 {
                continue;
            }
            if let Some(s) = name.to_string() {
                let s = s.trim().trim_matches('\0').to_string();
                if !s.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&s)) {
                    names.push(s);
                }
            }
        }
    }
    names
}

pub fn load_font_bytes_at(data: Vec<u8>, collection_index: u32) -> Option<LoadedFont> {
    let face = font_face_name(&data, collection_index);
    let names = font_registered_names(&data, collection_index, &face);
    let font = Font::parse(data, collection_index)?;
    Some(LoadedFont { face, names, font })
}

pub fn load_font_bytes(data: Vec<u8>) -> Option<LoadedFont> {
    load_font_bytes_at(data, 0)
}
