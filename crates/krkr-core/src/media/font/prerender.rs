//! TVP pre-rendered font (`.tft`) support
//! (`engine/krkr/src/core/media/font/PrerenderedFont.cpp`).
//!
//! KAGEX-style games (PreRenderFontEx / embFontLoader) pre-bake glyph bitmaps
//! into `.tft` files and map them onto logical font faces with
//! `Font.mapPrerenderedFont`.

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PrerenderKey {
    pub face: String,
    pub height: i64,
    pub flags: u32,
    pub angle: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PrerenderItem {
    pub offset: u32,
    pub width: u16,
    pub height: u16,
    pub origin_x: i16,
    pub origin_y: i16,
    pub inc_x: i16,
    pub inc_y: i16,
    pub inc: i16,
}

pub struct PrerenderFont {
    data: Vec<u8>,
    version: i32,
    index_count: usize,
    ch_index_off: usize,
    index_off: usize,
}

impl PrerenderFont {
    pub fn load(data: &[u8]) -> Option<Self> {
        if data.len() < 36 {
            return None;
        }
        if &data[0..22] != b"TVP pre-rendered font\x1a" {
            return None;
        }
        let version = data[22] as i32;
        if version != 0 && version != 1 {
            return None;
        }
        if data[23] != 2 {
            return None;
        }
        let index_count =
            u32::from_le_bytes([data[24], data[25], data[26], data[27]]) as usize;
        let ch_index_off =
            u32::from_le_bytes([data[28], data[29], data[30], data[31]]) as usize;
        let index_off = u32::from_le_bytes([data[32], data[33], data[34], data[35]]) as usize;
        if ch_index_off
            .checked_add(index_count.checked_mul(2)?)?
            .gt(&data.len())
        {
            return None;
        }
        if index_off
            .checked_add(index_count.checked_mul(20)?)?
            .gt(&data.len())
        {
            return None;
        }
        Some(PrerenderFont {
            data: data.to_vec(),
            version,
            index_count,
            ch_index_off,
            index_off,
        })
    }

    fn ch_at(&self, i: usize) -> u16 {
        let o = self.ch_index_off + i * 2;
        u16::from_le_bytes([self.data[o], self.data[o + 1]])
    }

    /// Binary search matching `tTVPPrerenderedFont::Find`.
    pub fn find(&self, ch: u16) -> Option<usize> {
        if self.index_count == 0 {
            return None;
        }
        let mut s = 0usize;
        let mut e = self.index_count;
        loop {
            let d = e - s;
            if d <= 1 {
                if self.ch_at(s) == ch {
                    return Some(s);
                }
                return None;
            }
            let m = s + (d >> 1);
            if self.ch_at(m) > ch {
                e = m;
            } else {
                s = m;
            }
        }
    }

    pub fn item(&self, i: usize) -> PrerenderItem {
        let o = self.index_off + i * 20;
        let d = &self.data;
        PrerenderItem {
            offset: u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]),
            width: u16::from_le_bytes([d[o + 4], d[o + 5]]),
            height: u16::from_le_bytes([d[o + 6], d[o + 7]]),
            origin_x: i16::from_le_bytes([d[o + 8], d[o + 9]]),
            origin_y: i16::from_le_bytes([d[o + 10], d[o + 11]]),
            inc_x: i16::from_le_bytes([d[o + 12], d[o + 13]]),
            inc_y: i16::from_le_bytes([d[o + 14], d[o + 15]]),
            // 20-byte struct: Offset(4) Width(2) Height(2) OriginX/Y, IncX/Y, Inc (-2 each) + Reserved(2).
            inc: i16::from_le_bytes([d[o + 16], d[o + 17]]),
        }
    }

    /// Decompress a glyph bitmap to `width * height` coverage bytes (each
    /// value upscaled by 4 with saturation, matching TVPUpscale65_255).
    pub fn retrieve(&self, i: usize) -> (i64, i64, Vec<u8>) {
        let item = self.item(i);
        let w = item.width as usize;
        let h = item.height as usize;
        let n = w * h;
        let mut out = vec![0u8; n];
        if n == 0 {
            return (item.width as i64, item.height as i64, out);
        }
        let mut p = item.offset as usize;
        let mut o = 0usize;
        while o < n && p < self.data.len() {
            let b = self.data[p];
            if self.version == 0 {
                if b == 0x41 {
                    p += 1;
                    if p >= self.data.len() {
                        break;
                    }
                    let last = if o > 0 { out[o - 1] } else { 0 };
                    let len = self.data[p] as usize;
                    p += 1;
                    for _ in 0..len {
                        if o < n {
                            out[o] = last;
                            o += 1;
                        }
                    }
                } else {
                    out[o] = b;
                    o += 1;
                    p += 1;
                }
            } else if b >= 0x41 {
                p += 1;
                let last = if o > 0 { out[o - 1] } else { 0 };
                let len = (b - 0x40) as usize;
                for _ in 0..len {
                    if o < n {
                        out[o] = last;
                        o += 1;
                    }
                }
            } else {
                out[o] = b;
                o += 1;
                p += 1;
            }
        }
        for v in out.iter_mut() {
            let c = (*v as u32) << 2;
            *v = c.min(255) as u8;
        }
        (w as i64, h as i64, out)
    }
}
