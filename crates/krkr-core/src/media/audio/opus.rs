//! Ogg Opus decoding via `opus-pure` (former `wuopus.dll` plugin,
//! `plugins/wuopus.cpp`).

use super::Pcm16Buffer;

pub(crate) fn is_ogg_opus(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || &bytes[..4] != b"OggS" {
        return false;
    }
    let probe = bytes.len().min(4096);
    bytes[..probe].windows(8).any(|w| w == b"OpusHead")
}

pub(crate) fn decode_opus(bytes: &[u8]) -> Result<Pcm16Buffer, String> {
    use opus_pure::{OggOpusReader, Trim, MAX_PACKET_SAMPLES};
    let mut reader = OggOpusReader::new(bytes).map_err(|e| format!("opus open failed: {}", e))?;
    let head = reader.head().clone();
    let channels = head.channel_count as usize;
    if channels == 0 {
        return Err("opus stream has no channels".to_string());
    }
    const RATE: i32 = 48_000;
    let mut decoder = head
        .decoder(RATE)
        .map_err(|e| format!("opus decoder init failed: {}", e))?;
    let mut trim = Trim::new(&head, RATE, channels)
        .map_err(|e| format!("opus trim init failed: {}", e))?;
    let mut block = vec![0.0f32; MAX_PACKET_SAMPLES * channels];
    let mut samples: Vec<i16> = Vec::new();
    for packet in reader.packets() {
        let packet = packet.map_err(|e| format!("opus read packet failed: {}", e))?;
        let n = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .map_err(|e| format!("opus decode failed: {}", e))?;
        for &v in trim.keep(&packet, &block[..n * channels]) {
            samples.push((v * 32768.0).clamp(-32768.0, 32767.0) as i16);
        }
    }
    Ok(Pcm16Buffer {
        sample_rate: RATE as u32,
        channels,
        samples,
    })
}
