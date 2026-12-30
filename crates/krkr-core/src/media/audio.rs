//! Audio decoding support: built-in decoders (RIFF WAVE, TCWF, Ogg Opus,
//! Symphonia-based formats) plus an optional plugin decoder hook
//! (`AudioDecoder`, reference `TVPRegisterWaveDecoderCreator`).

use std::sync::Arc;

mod opus;
pub(crate) mod symphonia_decode;
mod tcwf;

/// Decoded PCM buffer (interleaved `f32` samples).
#[derive(Clone, Debug)]
pub struct PcmBuffer {
    pub sample_rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
}

impl PcmBuffer {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels
        }
    }

    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }
}

/// Decoded compact PCM buffer (interleaved 16-bit samples).
#[derive(Clone, Debug)]
pub struct Pcm16Buffer {
    pub sample_rate: u32,
    pub channels: usize,
    pub samples: Vec<i16>,
}

impl Pcm16Buffer {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels
        }
    }

    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }
}

/// A wave decoder supplied by a plugin (`TVPRegisterWaveDecoderCreator`).
pub trait AudioDecoder: Send + Sync {
    fn name(&self) -> &'static str;
    /// Return `Some` when this decoder recognizes the input; `extension` is
    /// the lower-case storage extension including the dot (e.g. `".ogg"`).
    fn decode(&self, bytes: &[u8], extension: &str) -> Option<Result<Pcm16Buffer, String>>;
}

fn read_u16(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(p)?, *b.get(p + 1)?]))
}

fn read_u32(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(p)?,
        *b.get(p + 1)?,
        *b.get(p + 2)?,
        *b.get(p + 3)?,
    ]))
}

/// `TVPFindRIFFChunk`: scan chunks starting at `pos` for `mark`; returns
/// `(data_offset, chunk_size)`.
fn find_riff_chunk(bytes: &[u8], mut pos: usize, mark: &[u8; 4]) -> Option<(usize, usize)> {
    loop {
        if pos.checked_add(8)? > bytes.len() {
            return None;
        }
        if &bytes[pos..pos + 4] == mark {
            let size = read_u32(bytes, pos + 4)? as usize;
            return Some((pos + 8, size));
        }
        let size = read_u32(bytes, pos + 4)? as usize;
        pos = pos.checked_add(8)?.checked_add(size)?;
    }
}

/// Core RIFF WAVE decoder (reference `tTVPWDC_RIFFWave::Create`), supporting
/// PCM 8/16/24/32-bit and 32-bit IEEE float.
pub fn decode_riff_wave(bytes: &[u8], extension: &str) -> Option<Result<Pcm16Buffer, String>> {
    if extension != ".wav" {
        return None;
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (fmt, fmt_size) = find_riff_chunk(bytes, 12, b"fmt ")?;
    let format_tag = read_u16(bytes, fmt)?;
    if format_tag != 0x0001 && format_tag != 0x0003 && format_tag != 0xFFFE {
        return None;
    }
    if fmt_size < 16 || fmt.checked_add(16)? > bytes.len() {
        return None;
    }
    let channels = read_u16(bytes, fmt + 2)? as usize;
    let sample_rate = read_u32(bytes, fmt + 4)?;
    let block_align = read_u16(bytes, fmt + 12)? as usize;
    let mut bits_per_sample = read_u16(bytes, fmt + 14)? as usize;
    let ext_size = read_u16(bytes, fmt + 16).unwrap_or(0) as usize;
    let mut is_float = format_tag == 0x0003;
    let bytes_per_sample;
    if format_tag == 0xFFFE {
        if ext_size != 22 {
            return None;
        }
        if bits_per_sample & 7 != 0 {
            return None;
        }
        bytes_per_sample = bits_per_sample / 8;
        let valid_bits = read_u16(bytes, fmt + 18)? as usize;
        bits_per_sample = valid_bits;
        let guid = bytes.get(fmt + 24..fmt + 40)?;
        const PCM_GUID: [u8; 16] = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38,
            0x9b, 0x71,
        ];
        const FLOAT_GUID: [u8; 16] = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38,
            0x9b, 0x71,
        ];
        if guid == PCM_GUID {
            is_float = false;
        } else if guid == FLOAT_GUID {
            is_float = true;
        } else {
            return None;
        }
    } else {
        if bits_per_sample & 7 != 0 {
            return None;
        }
        bytes_per_sample = bits_per_sample / 8;
    }
    if bits_per_sample > 32 || bits_per_sample < 8 {
        return None;
    }
    if bits_per_sample > bytes_per_sample * 8 {
        return None;
    }
    if is_float && (bits_per_sample != 32 || bytes_per_sample != 4) {
        return None;
    }
    if channels == 0 || block_align != bytes_per_sample * channels {
        return None;
    }
    let fmt_end = fmt.checked_add(fmt_size)?;
    if fmt_end > bytes.len() {
        return None;
    }
    let (data_start, data_size) = find_riff_chunk(bytes, fmt_end, b"data")?;
    if data_size > bytes.len().saturating_sub(data_start) {
        return None;
    }
    let data = &bytes[data_start..data_start + data_size];
    let frame_size = bytes_per_sample * channels;
    let total_frames = data_size / frame_size;
    let mut samples = Vec::with_capacity(total_frames * channels);
    for i in 0..total_frames * channels {
        let o = i * bytes_per_sample;
        let sample = match (bytes_per_sample, is_float) {
            (1, false) => ((data[o] as i16) - 128) << 8,
            (2, false) => i16::from_le_bytes([data[o], data[o + 1]]),
            (3, false) => {
                let v = i32::from_le_bytes([0, data[o], data[o + 1], data[o + 2]]) >> 8;
                v as i16
            }
            (4, false) => {
                let v = i32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
                (v >> 16) as i16
            }
            (4, true) => {
                let v = f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
                (v * 32768.0).clamp(-32768.0, 32767.0) as i16
            }
            _ => return None,
        };
        samples.push(sample);
    }
    Some(Ok(Pcm16Buffer {
        sample_rate,
        channels,
        samples,
    }))
}

/// Try the built-in audio decoders: RIFF WAVE, TCWF, Ogg Opus and the
/// Symphonia-backed formats. Returns `None` when the input is not recognized.
pub fn decode_builtin_audio(
    bytes: &[u8],
    extension: &str,
) -> Option<Result<Pcm16Buffer, String>> {
    if let Some(r) = decode_riff_wave(bytes, extension) {
        return Some(r);
    }
    if tcwf::is_tcwf(bytes) {
        return Some(tcwf::decode_tcwf(bytes));
    }
    if opus::is_ogg_opus(bytes) {
        return Some(opus::decode_opus(bytes));
    }
    symphonia_decode::decode_by_symphonia(bytes, extension)
}

/// Try the built-in decoders and then all registered plugin decoders in
/// reference order (last registered first).
pub fn decode_audio_with_decoders(
    bytes: &[u8],
    extension: &str,
    decoders: &[Arc<dyn AudioDecoder>],
) -> Result<Pcm16Buffer, String> {
    if let Some(r) = decode_builtin_audio(bytes, extension) {
        return r;
    }
    for decoder in decoders.iter().rev() {
        if let Some(r) = decoder.decode(bytes, extension) {
            return r;
        }
    }
    Err("Unknown wave format".to_string())
}

/// Decode a WAV byte stream to interleaved `f32` PCM (utility/compat API).
pub fn decode_audio(bytes: &[u8]) -> Result<PcmBuffer, String> {
    let r = decode_riff_wave(bytes, ".wav")
        .ok_or_else(|| "Unsupported audio format".to_string())??;
    Ok(PcmBuffer {
        sample_rate: r.sample_rate,
        channels: r.channels,
        samples: r
            .samples
            .into_iter()
            .map(|v| v as f32 / 32768.0)
            .collect(),
    })
}

/// Decode a WAV byte stream to interleaved 16-bit PCM (utility/compat API).
pub fn decode_audio_i16(bytes: &[u8]) -> Result<Pcm16Buffer, String> {
    decode_riff_wave(bytes, ".wav").unwrap_or_else(|| Err("Unsupported audio format".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage() {
        assert!(decode_audio(b"not audio").is_err());
    }

    #[test]
    fn decodes_pcm_wave() {
        // Minimal 1-channel 8-bit PCM WAV with samples 0x80, 0xFF.
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + 2).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&2u32.to_le_bytes());
        wav.extend_from_slice(&[0x80, 0xFF]);
        let pcm = decode_riff_wave(&wav, ".wav").unwrap().unwrap();
        assert_eq!(pcm.sample_rate, 8000);
        assert_eq!(pcm.channels, 1);
        assert_eq!(pcm.samples, vec![0, 32512]);
    }
}
