//! Symphonia-based audio decoding for MP3/AAC/FLAC/Vorbis/MP4/WAV and other
//! formats (former wuffmpeg.dll / wuvorbis.dll plugins).

use std::io::{Cursor, Read};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::Pcm16Buffer;

struct MemorySource {
    inner: Cursor<Vec<u8>>,
}

impl Read for MemorySource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl std::io::Seek for MemorySource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for MemorySource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.get_ref().len() as u64)
    }
}

/// Ogg Vorbis granule position of the last page == total PCM frames.
fn ogg_total_frames(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 28 || &bytes[0..4] != b"OggS" {
        return None;
    }
    let mut i = bytes.len() - 27;
    let mut scanned = 0usize;
    loop {
        if &bytes[i..i + 4] == b"OggS" && bytes[i + 4] == 0 {
            let granule = i64::from_le_bytes([
                bytes[i + 6],
                bytes[i + 7],
                bytes[i + 8],
                bytes[i + 9],
                bytes[i + 10],
                bytes[i + 11],
                bytes[i + 12],
                bytes[i + 13],
            ]);
            if granule >= 0 {
                return Some(granule as u64);
            }
        }
        if i == 0 || scanned >= 131072 {
            return None;
        }
        i -= 1;
        scanned += 1;
    }
}

/// Header-only probe for compressed formats: returns (sample_rate, channels,
/// total_frames) without decoding the audio stream. Only used by the native
/// background-decode path in WaveSoundBuffer.open (wasm decodes synchronously).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn probe_compressed(bytes: &[u8], extension: &str) -> Option<(u32, usize, u64)> {
    let ext = extension.trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() || ext == "wav" || ext == "pcm" {
        return None;
    }
    let ogg_frames = ogg_total_frames(bytes);
    let source = MemorySource {
        inner: Cursor::new(bytes.to_vec()),
    };
    let source = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(&ext);
    if bytes.len() > 12 && &bytes[4..8] == b"ftyp" {
        hint.with_extension("mp4");
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .or_else(|| probed.format.default_track())?;
    let sample_rate = track.codec_params.sample_rate?;
    let channels = track.codec_params.channels?.count();
    if sample_rate == 0 || channels == 0 {
        return None;
    }
    let total = ogg_frames.or(track.codec_params.n_frames).unwrap_or(0);
    Some((sample_rate, channels, total))
}

pub(crate) fn decode_by_symphonia(
    bytes: &[u8],
    extension: &str,
) -> Option<Result<Pcm16Buffer, String>> {
    let source = MemorySource {
        inner: Cursor::new(bytes.to_vec()),
    };
    let source = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = extension.strip_prefix('.') {
        if !ext.is_empty() {
            hint.with_extension(ext);
        }
    } else if !extension.is_empty() {
        hint.with_extension(extension);
    }
    if bytes.len() > 12 && &bytes[4..8] == b"ftyp" {
        hint.with_extension("mp4");
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    Some(decode_probed(probed, ogg_total_frames(bytes)))
}

fn decode_probed(
    probed: symphonia::core::probe::ProbeResult,
    total_frames_hint: Option<u64>,
) -> Result<Pcm16Buffer, String> {
    let mut format = probed.format;
    let (track_id, codec_params) = {
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .or_else(|| format.default_track())
            .ok_or_else(|| "no audio track".to_string())?;
        (track.id, track.codec_params.clone())
    };
    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("decoder init failed: {}", e))?;
    let mut sample_rate = codec_params.sample_rate.unwrap_or(0);
    let mut channels = codec_params.channels.map(|c| c.count()).unwrap_or(0);
    let mut samples: Vec<i16> = Vec::new();
    let hint_frames = total_frames_hint.or(codec_params.n_frames).unwrap_or(0);
    if hint_frames > 0 && channels > 0 {
        samples.reserve((hint_frames as usize).saturating_mul(channels));
    }
    let mut sbuf: Option<((u32, usize), SampleBuffer<f32>)> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(format!("read packet failed: {}", e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if sample_rate == 0 {
                    sample_rate = spec.rate;
                }
                if channels == 0 {
                    channels = spec.channels.count();
                }
                let key = (spec.rate, spec.channels.count());
                let need_new = match &sbuf {
                    Some((k, _)) => *k != key,
                    None => true,
                };
                if need_new {
                    sbuf = Some((
                        key,
                        SampleBuffer::<f32>::new(decoded.capacity() as u64, spec),
                    ));
                }
                if let Some((_, sb)) = sbuf.as_mut() {
                    sb.copy_interleaved_ref(decoded);
                    samples.extend(
                        sb.samples()
                            .iter()
                            .map(|&x| (x * 32768.0).clamp(-32768.0, 32767.0) as i16),
                    );
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => return Err(format!("decode failed: {}", e)),
        }
    }
    Ok(Pcm16Buffer {
        sample_rate,
        channels,
        samples,
    })
}
