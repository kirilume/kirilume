//! Image decoders (`crates/krkr-core/src/image`).
//!
//! Mirrors the role of krkr's `core/media/image` + `plugins/Kirikiroid2/LoadPNG`
//! / `LoadJPEG` / `LoadBMP`: sniff the format, decode to RGBA8. Unlike the TJS2
//! crate this one depends on decoding libraries (`png`, `jpeg-decoder`).
//!
//! TLG5/TLG6 (kirikiri's own format) are not implemented yet.

mod tlg;
pub use tlg::decode_tlg;

use std::fmt;

/// Plugin-provided image decoder (`TVPRegisterGraphicLoadingHandler`).
pub trait ImageDecoder: Send + Sync {
    fn name(&self) -> &'static str;
    /// Return `Some` when `bytes` matches this format (decoding result or
    /// error message), `None` to let other decoders handle it.
    fn decode(&self, bytes: &[u8]) -> Option<Result<ImageRgba, String>>;
}

/// Decoded image in tightly packed RGBA8 (row-major, 4 bytes per pixel).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl ImageRgba {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = ((y * self.width + x) * 4) as usize;
        Some([
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    UnsupportedFormat,
    Png(String),
    Jpeg(String),
    BadDimensions(u32, u32),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::UnsupportedFormat => write!(f, "unsupported or unrecognised image format"),
            ImageError::Png(e) => write!(f, "png decode failed: {}", e),
            ImageError::Jpeg(e) => write!(f, "jpeg decode failed: {}", e),
            ImageError::BadDimensions(w, h) => write!(f, "bad image dimensions {}x{}", w, h),
        }
    }
}

impl std::error::Error for ImageError {}

/// Placement metadata of a PNG, read from its `oFFs` / `vpAg` / `pHYs` chunks.
///
/// Photoshop exports trimmed layer images with `oFFs` (where the layer sits on
/// the document) and `vpAg` (document size); kirikiri graphic loaders publish
/// these as the `offs_x` / `offs_y` / `offs_unit` / `vpag_w` / `vpag_h` members
/// of the load metainfo, and game scripts place expression patches from them
/// instead of the image origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PngPlacement {
    pub offs_x: i64,
    pub offs_y: i64,
    /// `true` when the offsets are already in pixels.
    pub unit_pixel: bool,
    pub vpag_w: Option<i64>,
    pub vpag_h: Option<i64>,
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn png_placement(bytes: &[u8]) -> Option<PngPlacement> {
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return None;
    }
    let mut offs: Option<(i32, i32, u8)> = None;
    let mut vpag: Option<(u32, u32)> = None;
    let mut ppm: Option<(u32, u32)> = None;
    let mut p = 8usize;
    while p + 8 <= bytes.len() {
        let len = be32(bytes, p) as usize;
        let ty = &bytes[p + 4..p + 8];
        let start = p + 8;
        let end = start + len;
        if end + 4 > bytes.len() {
            break;
        }
        let d = &bytes[start..end];
        match ty {
            b"oFFs" if len >= 9 => offs = Some((be32(d, 0) as i32, be32(d, 4) as i32, d[8])),
            b"vpAg" if len >= 9 => vpag = Some((be32(d, 0), be32(d, 4))),
            b"pHYs" if len >= 9 && d[8] == 1 => ppm = Some((be32(d, 0), be32(d, 4))),
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        p = end + 4;
    }
    let (x, y, unit) = offs?;
    // Micrometre offsets (unit 1) are scaled to pixels through the pHYs density.
    let (x, y, unit_pixel) = if unit == 1 {
        match ppm {
            Some((px, py)) if px > 0 && py > 0 => {
                ((x as i64 * px as i64) / 1_000_000, (y as i64 * py as i64) / 1_000_000, true)
            }
            _ => (x as i64, y as i64, false),
        }
    } else {
        (x as i64, y as i64, unit == 0)
    };
    Some(PngPlacement {
        offs_x: x,
        offs_y: y,
        unit_pixel,
        vpag_w: vpag.map(|v| v.0 as i64),
        vpag_h: vpag.map(|v| v.1 as i64),
    })
}

/// Decoded 8-bit image (province maps / palette indices).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image8 {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn luma_from_rgba(img: &ImageRgba) -> Image8 {
    let mut pixels = Vec::with_capacity((img.width * img.height) as usize);
    for p in img.pixels.chunks_exact(4) {
        let (r, g, b, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3]);
        let lum = if r == g && g == b {
            r as u8
        } else {
            ((r * 299 + g * 587 + b * 114) / 1000) as u8
        };
        pixels.push(if a == 0 { 0 } else { lum });
    }
    Image8 {
        width: img.width,
        height: img.height,
        pixels,
    }
}

/// Decode an image in the original `glmPalettized` mode used for province
/// maps: indexed PNG pixels yield raw palette indices, grayscale/other
/// formats yield 8-bit luminance.
pub fn decode_image_province(bytes: &[u8]) -> Result<Image8, ImageError> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let mut decoder = png::Decoder::new(bytes);
        decoder.set_transformations(png::Transformations::IDENTITY);
        let mut reader = decoder
            .read_info()
            .map_err(|e| ImageError::Png(e.to_string()))?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| ImageError::Png(e.to_string()))?;
        let data = &buf[..info.buffer_size()];
        if info.color_type == png::ColorType::Indexed {
            let w = info.width as usize;
            let h = info.height as usize;
            let bd = match info.bit_depth {
                png::BitDepth::One => 1u8,
                png::BitDepth::Two => 2,
                png::BitDepth::Four => 4,
                png::BitDepth::Eight => 8,
                png::BitDepth::Sixteen => 16,
            };
            if bd == 16 {
                return Err(ImageError::Png(
                    "unsupported color type for palette image".to_string(),
                ));
            }
            let mut out = vec![0u8; w * h];
            for y in 0..h {
                let row = &data[y * info.line_size..];
                if bd == 8 {
                    let n = w.min(row.len());
                    out[y * w..y * w + n].copy_from_slice(&row[..n]);
                } else {
                    let mask = (1u8 << bd) - 1;
                    for x in 0..w {
                        let bitpos = x * bd as usize;
                        if bitpos / 8 >= row.len() {
                            break;
                        }
                        let shift = 8 - bd as usize - (bitpos % 8);
                        out[y * w + x] = (row[bitpos / 8] >> shift) & mask;
                    }
                }
            }
            return Ok(Image8 {
                width: info.width,
                height: info.height,
                pixels: out,
            });
        }
        let rgba = decode_png(bytes)?;
        return Ok(luma_from_rgba(&rgba));
    }
    let rgba = decode_image(bytes)?;
    Ok(luma_from_rgba(&rgba))
}

/// Sniff the container from magic bytes and decode.
pub fn decode_image(bytes: &[u8]) -> Result<ImageRgba, ImageError> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return decode_png(bytes);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return decode_jpeg(bytes);
    }
    if bytes.len() >= 2 && bytes[0] == b'B' && bytes[1] == b'M' {
        return decode_bmp(bytes);
    }
    if bytes.len() >= 11 && &bytes[0..3] == b"TLG" {
        return decode_tlg(bytes);
    }
    Err(ImageError::UnsupportedFormat)
}

/// Decode PNG to RGBA8. Palette / low-bit-depth / tRNS inputs are expanded.
pub fn decode_png(bytes: &[u8]) -> Result<ImageRgba, ImageError> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| ImageError::Png(e.to_string()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| ImageError::Png(e.to_string()))?;
    let width = info.width;
    let height = info.height;
    let data = &buf[..info.buffer_size()];
    let pixels = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for chunk in data.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 0xFF]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for chunk in data.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for &g in data {
                out.extend_from_slice(&[g, g, g, 0xFF]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(ImageError::Png(
                "indexed PNG was not expanded by libpng".to_string(),
            ))
        }
    };
    Ok(ImageRgba {
        width,
        height,
        pixels,
    })
}

/// Decode JPEG (baseline/progressive) to RGBA8 via `jpeg-decoder`.
pub fn decode_jpeg(bytes: &[u8]) -> Result<ImageRgba, ImageError> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    let data = decoder
        .decode()
        .map_err(|e| ImageError::Jpeg(e.to_string()))?;
    let info = decoder
        .info()
        .ok_or_else(|| ImageError::Jpeg("missing image info".to_string()))?;
    let width = info.width as u32;
    let height = info.height as u32;
    let pixels = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for chunk in data.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 0xFF]);
            }
            out
        }
        jpeg_decoder::PixelFormat::L8 => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for g in data {
                out.extend_from_slice(&[g, g, g, 0xFF]);
            }
            out
        }
        jpeg_decoder::PixelFormat::L16 => {
            let mut out = Vec::with_capacity((width * height * 4) as usize);
            for pair in data.chunks_exact(2) {
                let g = pair[0];
                out.extend_from_slice(&[g, g, g, 0xFF]);
            }
            out
        }
        other => {
            return Err(ImageError::Jpeg(format!(
                "unsupported JPEG pixel format {:?}",
                other
            )))
        }
    };
    Ok(ImageRgba {
        width,
        height,
        pixels,
    })
}

/// Decode uncompressed 24/32-bit BMP to RGBA8 (bottom-up or top-down).
pub fn decode_bmp(bytes: &[u8]) -> Result<ImageRgba, ImageError> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return Err(ImageError::UnsupportedFormat);
    }
    let pixel_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size < 40 {
        return Err(ImageError::UnsupportedFormat);
    }
    let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let height_raw = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    if width <= 0 || height_raw == 0 || (bpp != 24 && bpp != 32) {
        return Err(ImageError::UnsupportedFormat);
    }
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    let width = width as u32;
    let bytes_per_px = (bpp / 8) as usize;
    let row_stride = ((width as usize * bytes_per_px) + 3) & !3;
    if pixel_offset + row_stride * height as usize > bytes.len() {
        return Err(ImageError::BadDimensions(width, height));
    }
    let mut out = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        let src_row = if top_down { y } else { height as usize - 1 - y };
        let row = &bytes[pixel_offset + src_row * row_stride..];
        for x in 0..width as usize {
            let s = &row[x * bytes_per_px..x * bytes_per_px + bytes_per_px];
            let d = (y * width as usize + x) * 4;
            out[d] = s[2];
            out[d + 1] = s[1];
            out[d + 2] = s[0];
            out[d + 3] = if bytes_per_px == 4 { s[3] } else { 0xFF };
        }
    }
    Ok(ImageRgba {
        width,
        height,
        pixels: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1x1 opaque red RGBA PNG (generated with zlib + struct).
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn decodes_tiny_png() {
        let img = decode_image(TINY_PNG).expect("png should decode");
        assert_eq!((img.width, img.height), (1, 1));
        assert_eq!(img.pixel(0, 0), Some([255, 0, 0, 255]));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(decode_image(b"not an image").unwrap_err(), ImageError::UnsupportedFormat);
    }

    #[test]
    fn reads_png_placement_chunks() {
        fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&(data.len() as u32).to_be_bytes());
            v.extend_from_slice(kind);
            v.extend_from_slice(data);
            v.extend_from_slice(&[0, 0, 0, 0]); // crc: the scanner does not verify it
            v
        }
        let mut bytes = TINY_PNG[..8].to_vec();
        bytes.extend_from_slice(&chunk(b"IHDR", &TINY_PNG[16..29]));
        let mut offs = Vec::new();
        offs.extend_from_slice(&478i32.to_be_bytes());
        offs.extend_from_slice(&162i32.to_be_bytes());
        offs.push(0);
        bytes.extend_from_slice(&chunk(b"oFFs", &offs));
        let mut vpag = Vec::new();
        vpag.extend_from_slice(&1920u32.to_be_bytes());
        vpag.extend_from_slice(&1080u32.to_be_bytes());
        vpag.push(0);
        bytes.extend_from_slice(&chunk(b"vpAg", &vpag));
        bytes.extend_from_slice(&TINY_PNG[33..]);

        let pl = png_placement(&bytes).expect("oFFs should be reported");
        assert_eq!((pl.offs_x, pl.offs_y), (478, 162));
        assert_eq!((pl.vpag_w, pl.vpag_h), (Some(1920), Some(1080)));
        assert!(pl.unit_pixel);
        assert!(png_placement(TINY_PNG).is_none());
    }
}
