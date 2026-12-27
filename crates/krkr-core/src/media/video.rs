//! MP4 (ISO BMFF) video track demuxing + pure-Rust H.264 decoding.

use rust_h264::decoder::{ChromaFormat, OrderedDecoder};
use rust_h264::nal::{parse_avcc, parse_avcc_config, parse_sps_info};

#[derive(Clone, Debug)]
pub struct VideoSample {
    pub offset: usize,
    pub size: usize,
    pub dts: i64,
    pub cts: i64,
    pub duration: i64,
}

#[derive(Clone, Debug)]
pub struct Mp4VideoInfo {
    pub width: u32,
    pub height: u32,
    pub timescale: u32,
    pub edit_media_time: i64,
    pub avcc: Vec<u8>,
    pub samples: Vec<VideoSample>,
    pub duration_ms: i64,
    pub fps: f64,
    pub total_time_ms: i64,
}

#[derive(Clone, Debug)]
struct Boxy {
    typ: [u8; 4],
    payload: usize,
    end: usize,
}

fn be16(b: &[u8], o: usize) -> u16 {
    if o + 2 <= b.len() {
        u16::from_be_bytes([b[o], b[o + 1]])
    } else {
        0
    }
}
fn be32(b: &[u8], o: usize) -> u32 {
    if o + 4 <= b.len() {
        u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0
    }
}
fn be64(b: &[u8], o: usize) -> u64 {
    if o + 8 <= b.len() {
        u64::from_be_bytes([
            b[o],
            b[o + 1],
            b[o + 2],
            b[o + 3],
            b[o + 4],
            b[o + 5],
            b[o + 6],
            b[o + 7],
        ])
    } else {
        0
    }
}

fn parse_boxes(data: &[u8], start: usize, end: usize) -> Vec<Boxy> {
    let mut out = Vec::new();
    let mut p = start;
    let end = end.min(data.len());
    while p + 8 <= end {
        let size32 = be32(data, p);
        let typ = [data[p + 4], data[p + 5], data[p + 6], data[p + 7]];
        let (size, hdr) = if size32 == 1 {
            let s = be64(data, p + 8);
            if s < 16 {
                break;
            }
            (s as usize, 16usize)
        } else if size32 == 0 {
            (end - p, 8usize)
        } else {
            (size32 as usize, 8usize)
        };
        if size < hdr || p + size > end {
            break;
        }
        out.push(Boxy {
            typ,
            payload: p + hdr,
            end: p + size,
        });
        p += size;
    }
    out
}

fn find<'a>(boxes: &'a [Boxy], typ: &[u8; 4]) -> Option<&'a Boxy> {
    boxes.iter().find(|b| &b.typ == typ)
}

fn find_in(data: &[u8], b: &Boxy, typ: &[u8; 4]) -> Option<Boxy> {
    parse_boxes(data, b.payload, b.end)
        .into_iter()
        .find(|c| &c.typ == typ)
}

/// Parse the first H.264 video track of an MP4/ISO BMFF file.
pub fn parse_mp4_video(data: &[u8]) -> Result<Mp4VideoInfo, String> {
    let top = parse_boxes(data, 0, data.len());
    let moov = find(&top, b"moov").ok_or_else(|| "mp4: moov box not found".to_string())?;
    let moov_boxes = parse_boxes(data, moov.payload, moov.end);
    let traks: Vec<&Boxy> = moov_boxes.iter().filter(|b| &b.typ == b"trak").collect();
    let mut max_track_ms: i64 = 0;
    for trak in &traks {
        let trak_boxes = parse_boxes(data, trak.payload, trak.end);
        let mdia = match find(&trak_boxes, b"mdia") {
            Some(m) => m,
            None => continue,
        };
        let mdia_boxes = parse_boxes(data, mdia.payload, mdia.end);
        if let Some(mdhd) = find(&mdia_boxes, b"mdhd") {
            let ver = *data.get(mdhd.payload).unwrap_or(&0);
            let (ts, dur) = if ver == 1 {
                (be32(data, mdhd.payload + 20), be64(data, mdhd.payload + 24))
            } else {
                (be32(data, mdhd.payload + 12), be32(data, mdhd.payload + 16) as u64)
            };
            if ts > 0 {
                let ms = ((dur as u128 * 1000) / ts as u128) as i64;
                if ms > max_track_ms {
                    max_track_ms = ms;
                }
            }
        }
    }
    for trak in traks {
        let trak_boxes = parse_boxes(data, trak.payload, trak.end);
        let mdia = match find(&trak_boxes, b"mdia") {
            Some(m) => m,
            None => continue,
        };
        let mdia_boxes = parse_boxes(data, mdia.payload, mdia.end);
        let hdlr = match find(&mdia_boxes, b"hdlr") {
            Some(h) => h,
            None => continue,
        };
        let handler = if hdlr.payload + 12 <= hdlr.end {
            &data[hdlr.payload + 8..hdlr.payload + 12]
        } else {
            continue;
        };
        if handler != b"vide" {
            continue;
        }
        let mdhd = find(&mdia_boxes, b"mdhd")
            .ok_or_else(|| "mp4: mdhd not found".to_string())?;
        let version = *data.get(mdhd.payload).unwrap_or(&0);
        let (timescale, _mdhd_duration) = if version == 1 {
            (be32(data, mdhd.payload + 20), be64(data, mdhd.payload + 24))
        } else {
            (
                be32(data, mdhd.payload + 12),
                be32(data, mdhd.payload + 16) as u64,
            )
        };
        let timescale = if timescale == 0 { 1 } else { timescale };

        // edit list
        let mut edit_media_time: i64 = 0;
        if let Some(edts) = find(&trak_boxes, b"edts") {
            if let Some(elst) = find_in(data, edts, b"elst") {
                let ver = *data.get(elst.payload).unwrap_or(&0);
                let count = be32(data, elst.payload + 4);
                if count > 0 {
                    edit_media_time = if ver == 1 {
                        be64(data, elst.payload + 16) as i64
                    } else {
                        be32(data, elst.payload + 12) as i32 as i64
                    };
                }
            }
        }

        let minf = match find(&mdia_boxes, b"minf") {
            Some(m) => m,
            None => continue,
        };
        let stbl = match find_in(data, minf, b"stbl") {
            Some(s) => s,
            None => continue,
        };
        let stbl_boxes = parse_boxes(data, stbl.payload, stbl.end);
        let stsd = find(&stbl_boxes, b"stsd")
            .ok_or_else(|| "mp4: stsd not found".to_string())?;
        let entry_count = be32(data, stsd.payload + 4);
        if entry_count == 0 {
            continue;
        }
        let entry_start = stsd.payload + 8;
        let entry_size = be32(data, entry_start) as usize;
        let entry_end = (entry_start + entry_size).min(stsd.end);
        if entry_size < 8 || entry_start + 8 > entry_end {
            continue;
        }
        let codec = &data[entry_start + 4..entry_start + 8];
        if codec != b"avc1" && codec != b"avc3" {
            return Err("mp4: unsupported video codec (only H.264/AVC is supported)".to_string());
        }
        let ep = entry_start + 8;
        let mut width = be16(data, ep + 24) as u32;
        let mut height = be16(data, ep + 26) as u32;
        // tkhd fallback for display size
        if let Some(tkhd) = find(&trak_boxes, b"tkhd") {
            let tv = *data.get(tkhd.payload).unwrap_or(&0);
            let base = if tv == 1 { tkhd.payload + 88 } else { tkhd.payload + 76 };
            let tw = (be32(data, base) >> 16) as u32;
            let th = (be32(data, base + 4) >> 16) as u32;
            if width == 0 {
                width = tw;
            }
            if height == 0 {
                height = th;
            }
        }
        // find avcC child box
        let mut avcc: Option<Vec<u8>> = None;
        if ep + 78 <= entry_end {
            for c in parse_boxes(data, ep + 78, entry_end) {
                if &c.typ == b"avcC" {
                    avcc = Some(data[c.payload..c.end].to_vec());
                    break;
                }
            }
        }
        let avcc = avcc.ok_or_else(|| "mp4: avcC box not found".to_string())?;

        // time-to-sample
        let stts = find(&stbl_boxes, b"stts")
            .ok_or_else(|| "mp4: stts not found".to_string())?;
        let stts_count = be32(data, stts.payload + 4) as usize;
        let mut dts: Vec<i64> = Vec::new();
        let mut durations: Vec<i64> = Vec::new();
        let mut cur = 0i64;
        for i in 0..stts_count {
            let o = stts.payload + 8 + i * 8;
            if o + 8 > stts.end {
                break;
            }
            let count = be32(data, o) as usize;
            let delta = be32(data, o + 4) as i64;
            for _ in 0..count {
                dts.push(cur);
                durations.push(delta);
                cur += delta;
            }
        }
        // composition offset
        let mut ctts_off: Vec<i64> = Vec::new();
        if let Some(ctts) = find(&stbl_boxes, b"ctts") {
            let ver = *data.get(ctts.payload).unwrap_or(&0);
            let count = be32(data, ctts.payload + 4) as usize;
            for i in 0..count {
                let o = ctts.payload + 8 + i * 8;
                if o + 8 > ctts.end {
                    break;
                }
                let n = be32(data, o) as usize;
                let off = if ver == 1 {
                    be32(data, o + 4) as i32 as i64
                } else {
                    be32(data, o + 4) as i64
                };
                for _ in 0..n {
                    ctts_off.push(off);
                }
            }
        }
        // sample sizes
        let stsz = find(&stbl_boxes, b"stsz")
            .ok_or_else(|| "mp4: stsz not found".to_string())?;
        let fixed_size = be32(data, stsz.payload + 4) as usize;
        let sample_count = be32(data, stsz.payload + 8) as usize;
        let mut sizes: Vec<usize> = Vec::with_capacity(sample_count.min(1 << 20));
        if fixed_size > 0 {
            sizes.resize(sample_count, fixed_size);
        } else {
            for i in 0..sample_count {
                sizes.push(be32(data, stsz.payload + 12 + i * 4) as usize);
            }
        }
        // sample-to-chunk
        let stsc = find(&stbl_boxes, b"stsc")
            .ok_or_else(|| "mp4: stsc not found".to_string())?;
        let stsc_count = be32(data, stsc.payload + 4) as usize;
        let mut sc: Vec<(u32, u32)> = Vec::new();
        for i in 0..stsc_count {
            let o = stsc.payload + 8 + i * 12;
            sc.push((be32(data, o), be32(data, o + 4)));
        }
        // chunk offsets
        let mut chunks: Vec<u64> = Vec::new();
        if let Some(stco) = find(&stbl_boxes, b"stco") {
            let n = be32(data, stco.payload + 4) as usize;
            for i in 0..n {
                chunks.push(be32(data, stco.payload + 8 + i * 4) as u64);
            }
        } else if let Some(co64) = find(&stbl_boxes, b"co64") {
            let n = be32(data, co64.payload + 4) as usize;
            for i in 0..n {
                chunks.push(be64(data, co64.payload + 8 + i * 8));
            }
        }
        // build sample list
        let total = sizes.len();
        let mut samples = Vec::with_capacity(total);
        let mut si = 0usize;
        for (ci, &chunk_off) in chunks.iter().enumerate() {
            if si >= total {
                break;
            }
            let chunk_no = (ci + 1) as u32;
            let mut spc = 0u32;
            for &(first, count) in &sc {
                if first <= chunk_no {
                    spc = count;
                } else {
                    break;
                }
            }
            let mut off = chunk_off as usize;
            for _ in 0..spc {
                if si >= total {
                    break;
                }
                let sz = sizes[si];
                if off.checked_add(sz).map(|e| e > data.len()).unwrap_or(true) {
                    break;
                }
                let d = dts.get(si).copied().unwrap_or(0);
                let dur = durations.get(si).copied().unwrap_or(0);
                let co = ctts_off.get(si).copied().unwrap_or(0);
                samples.push(VideoSample {
                    offset: off,
                    size: sz,
                    dts: d,
                    cts: d + co,
                    duration: dur,
                });
                off += sz;
                si += 1;
            }
        }
        if samples.is_empty() {
            return Err("mp4: video track has no samples".to_string());
        }
        let max_end = samples
            .iter()
            .map(|s| s.cts + s.duration.max(1))
            .max()
            .unwrap_or(0);
        let min_start = samples.iter().map(|s| s.cts).min().unwrap_or(0);
        let mut edit_off = edit_media_time;
        if edit_off == 0 && min_start > 0 {
            // No edit list: presentation starts at first CTS.
            edit_off = min_start;
        }
        let end_ticks = (max_end - edit_off).max(1);
        let duration_ms = ((end_ticks as f64 * 1000.0) / timescale as f64).round() as i64;
        let used = samples.len().min(durations.len());
        let total_ticks: i64 = durations[..used].iter().sum();
        let fps = if total_ticks > 0 {
            used as f64 * timescale as f64 / total_ticks as f64
        } else {
            0.0
        };
        let total_time_ms = if max_track_ms > 0 { max_track_ms } else { duration_ms };
        return Ok(Mp4VideoInfo {
            width,
            height,
            timescale,
            edit_media_time: edit_off,
            avcc,
            samples,
            duration_ms,
            fps,
            total_time_ms,
        });
    }
    Err("mp4: no H.264 video track found".to_string())
}

/// Decoded frame in planar YUV form.
pub struct YuvFrame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub chroma_y_shift: u32,
    pub bit_depth: u8,
}

const Y_COEFF: [i32; 256] = {
    let mut table = [0i32; 256];
    let mut i = 0usize;
    while i < 256 {
        let c = i as i32 - 16;
        table[i] = 298 * if c > 0 { c } else { 0 };
        i += 1;
    }
    table
};

impl YuvFrame {
    /// Convert to straight-alpha RGBA8 (BT.601 limited range, as used by
    /// typical MPEG/H.264 video).
    pub fn to_rgba(&self) -> Vec<u8> {
        let w = self.width as usize;
        let h = self.height as usize;
        if self.bit_depth <= 8
            && self.chroma_y_shift == 1
            && w % 2 == 0
            && h % 2 == 0
            && self.y.len() >= w * h
        {
            let cw = w / 2;
            let ch = h / 2;
            if self.u.len() >= cw * ch && self.v.len() >= cw * ch {
                let mut out = vec![255u8; w * h * 4];
                for y in 0..h {
                    let yrow = &self.y[y * w..(y + 1) * w];
                    let cy = y >> 1;
                    let urow = &self.u[cy * cw..(cy + 1) * cw];
                    let vrow = &self.v[cy * cw..(cy + 1) * cw];
                    let orow = &mut out[y * w * 4..(y + 1) * w * 4];
                    for x in 0..cw {
                        let u = urow[x] as i32 - 128;
                        let v = vrow[x] as i32 - 128;
                        let r_add = 409 * v + 128;
                        let g_add = -100 * u - 208 * v + 128;
                        let b_add = 516 * u + 128;
                        let y0 = Y_COEFF[yrow[x * 2] as usize];
                        let y1 = Y_COEFF[yrow[x * 2 + 1] as usize];
                        let o = x * 8;
                        orow[o] = ((y0 + r_add) >> 8).clamp(0, 255) as u8;
                        orow[o + 1] = ((y0 + g_add) >> 8).clamp(0, 255) as u8;
                        orow[o + 2] = ((y0 + b_add) >> 8).clamp(0, 255) as u8;
                        orow[o + 4] = ((y1 + r_add) >> 8).clamp(0, 255) as u8;
                        orow[o + 5] = ((y1 + g_add) >> 8).clamp(0, 255) as u8;
                        orow[o + 6] = ((y1 + b_add) >> 8).clamp(0, 255) as u8;
                    }
                }
                return out;
            }
        }
        let mut out = vec![255u8; w * h * 4];
        let cw = (self.width >> 1).max(1) as usize;
        let ch = (self.height >> self.chroma_y_shift).max(1) as usize;
        let shift = if self.bit_depth > 8 { self.bit_depth - 8 } else { 0 };
        let y_at = |x: usize, y: usize| -> i32 {
            let idx = y * w + x;
            if idx < self.y.len() {
                if self.bit_depth > 8 && idx * 2 + 1 < self.y.len() {
                    u16::from_le_bytes([self.y[idx * 2], self.y[idx * 2 + 1]]) as i32 >> shift
                } else {
                    self.y[idx] as i32
                }
            } else {
                0
            }
        };
        let uv_at = |plane: &[u8], x: usize, y: usize| -> i32 {
            let cx = (x >> 1).min(cw.saturating_sub(1));
            let cy = (if self.chroma_y_shift == 0 { y } else { y >> 1 }).min(ch.saturating_sub(1));
            let idx = cy * cw + cx;
            if self.bit_depth > 8 && idx * 2 + 1 < plane.len() {
                u16::from_le_bytes([plane[idx * 2], plane[idx * 2 + 1]]) as i32 >> shift
            } else if idx < plane.len() {
                plane[idx] as i32
            } else {
                128
            }
        };
        for y in 0..h {
            let mut di = y * w * 4;
            for x in 0..w {
                let yv = y_at(x, y);
                let u = uv_at(&self.u, x, y) - 128;
                let v = uv_at(&self.v, x, y) - 128;
                let c = (yv - 16).max(0);
                let r = (298 * c + 409 * v + 128) >> 8;
                let g = (298 * c - 100 * u - 208 * v + 128) >> 8;
                let b = (298 * c + 516 * u + 128) >> 8;
                out[di] = r.clamp(0, 255) as u8;
                out[di + 1] = g.clamp(0, 255) as u8;
                out[di + 2] = b.clamp(0, 255) as u8;
                out[di + 3] = 255;
                di += 4;
            }
        }
        out
    }
}

impl From<rust_h264::decoder::Frame> for YuvFrame {
    fn from(f: rust_h264::decoder::Frame) -> Self {
        let chroma_y_shift = match f.chroma_format {
            ChromaFormat::Yuv420 => 1,
            ChromaFormat::Yuv422 => 0,
        };
        YuvFrame {
            width: f.width,
            height: f.height,
            y: f.y,
            u: f.u,
            v: f.v,
            chroma_y_shift,
            bit_depth: f.bit_depth,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv420_to_rgba_fast_path_matches_scalar() {
        let (w, h) = (4usize, 2usize);
        let y: Vec<u8> = (0..w * h).map(|i| (16 + i * 29) as u8).collect();
        let u: Vec<u8> = vec![90, 200];
        let v: Vec<u8> = vec![180, 40];
        let frame = YuvFrame {
            width: w as u32,
            height: h as u32,
            y: y.clone(),
            u: u.clone(),
            v: v.clone(),
            chroma_y_shift: 1,
            bit_depth: 8,
        };
        let got = frame.to_rgba();
        let mut expected = vec![255u8; w * h * 4];
        for yy in 0..h {
            for xx in 0..w {
                let idx = yy * w + xx;
                let c = (y[idx] as i32 - 16).max(0);
                let ci = (yy / 2) * (w / 2) + xx / 2;
                let uu = u[ci] as i32 - 128;
                let vv = v[ci] as i32 - 128;
                let r = ((298 * c + 409 * vv + 128) >> 8).clamp(0, 255) as u8;
                let g = ((298 * c - 100 * uu - 208 * vv + 128) >> 8).clamp(0, 255) as u8;
                let b = ((298 * c + 516 * uu + 128) >> 8).clamp(0, 255) as u8;
                expected[idx * 4..idx * 4 + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        assert_eq!(got, expected);
    }
}

/// Streaming H.264 decoder fed with AVCC length-prefixed MP4 samples.
/// Returns frames in display order paired with the container PTS attached to
/// the picture that starts each access unit (handles B-frame reordering).
pub struct H264Stream {
    decoder: OrderedDecoder<i64>,
    length_size: usize,
}

impl H264Stream {
    pub fn new(avcc: &[u8]) -> Result<Self, String> {
        let cfg = parse_avcc_config(avcc).map_err(|e| format!("avcC: {}", e))?;
        let max_reorder = cfg
            .sps_nals
            .iter()
            .filter_map(|nal| parse_sps_info(nal).ok())
            .filter_map(|info| info.max_reorder_frames)
            .max();
        let mut decoder: OrderedDecoder<i64> = match max_reorder {
            Some(n) => OrderedDecoder::with_max_depth((n as usize + 1).max(1)),
            None => OrderedDecoder::new(),
        };
        for nal in cfg.sps_nals.iter().chain(cfg.pps_nals.iter()) {
            decoder
                .decode_nal_with_meta(nal, 0)
                .map_err(|e| format!("h264 param decode failed: {:?}", e))?;
        }
        Ok(H264Stream {
            decoder,
            length_size: cfg.length_size,
        })
    }

    pub fn feed(
        &mut self,
        sample: &[u8],
        pts: i64,
    ) -> Result<Vec<(i64, YuvFrame)>, String> {
        let nals = parse_avcc(sample, self.length_size);
        let mut out = Vec::new();
        for nal in &nals {
            let frames = self
                .decoder
                .decode_nal_with_meta(nal, pts)
                .map_err(|e| format!("h264 decode failed: {:?}", e))?;
            for (frame, frame_pts) in frames {
                out.push((frame_pts, YuvFrame::from(frame)));
            }
        }
        Ok(out)
    }

    pub fn flush(&mut self) -> Vec<(i64, YuvFrame)> {
        self.decoder
            .flush_with_meta()
            .into_iter()
            .map(|(frame, pts)| (pts, YuvFrame::from(frame)))
            .collect()
    }
}
