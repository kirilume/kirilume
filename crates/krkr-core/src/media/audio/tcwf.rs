//! TCWF (`TCWF0\x1a`) MS-ADPCM + IMA-ADPCM decoder (former `wutcwf.dll`
//! plugin, ported from `plugins/wutcwf.cpp`).

use super::Pcm16Buffer;

pub(crate) fn is_tcwf(bytes: &[u8]) -> bool {
    bytes.len() >= 24 && &bytes[..6] == b"TCWF0\x1a"
}

pub(crate) fn decode_tcwf(bytes: &[u8]) -> Result<Pcm16Buffer, String> {
    const ADAPTATION_TABLE: [i32; 16] = [
        230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
    ];
    const ADAPT_COEFF1: [i32; 7] = [256, 512, 0, 192, 240, 460, 392];
    const ADAPT_COEFF2: [i32; 7] = [0, -256, 0, 64, 0, -208, -232];
    const IMA_INDEX_ADJUST: [i32; 16] = [
        -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
    ];
    const IMA_STEP_SIZE: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55,
        60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307,
        337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411,
        1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358,
        5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818,
        18500, 20350, 22385, 24623, 27086, 29794, 32767,
    ];
    if bytes.len() < 24 {
        return Err("invalid TCWF header".to_string());
    }
    let rd_i32 = |o: usize| -> i32 {
        i32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
    };
    let channels = bytes[6] as usize;
    if channels == 0 || channels > 8 {
        return Err("invalid TCWF channels".to_string());
    }
    let frequency = rd_i32(8);
    let bytesperblock = rd_i32(16);
    let samplesperblock = rd_i32(20);
    if frequency <= 0 || bytesperblock < 32 || samplesperblock < 2 {
        return Err("invalid TCWF header".to_string());
    }
    let block_size = bytesperblock as usize;
    let spb = samplesperblock as usize;
    let data_start = 24usize;
    let block_span = block_size
        .checked_mul(channels)
        .ok_or_else(|| "invalid TCWF block size".to_string())?;
    let mut out_samples: Vec<i16> = Vec::new();
    let mut pos = data_start;
    while pos
        .checked_add(block_span)
        .map(|e| e <= bytes.len())
        .unwrap_or(false)
    {
        let mut samples = vec![0i16; spb * channels];
        for chan in 0..channels {
            let base = pos + chan * block_size;
            let hdr = &bytes[base..base + 32];
            let data = &bytes[base + 32..base + block_size];
            let ms_sample0 = i16::from_le_bytes([hdr[0], hdr[1]]) as i32;
            let ms_sample1 = i16::from_le_bytes([hdr[2], hdr[3]]) as i32;
            let ms_idelta = i16::from_le_bytes([hdr[4], hdr[5]]) as i32;
            let bpred = hdr[6] as usize;
            let ima_stepindex = hdr[7] as i32;
            if bpred >= 7 {
                return Err("invalid TCWF block predictor".to_string());
            }
            let at = |k: usize| -> usize { k * channels + chan };
            samples[at(0)] = ms_sample0 as i16;
            samples[at(1)] = ms_sample1 as i16;
            let mut idelta = ms_idelta;
            for k in 2..spb {
                let p = k - 2;
                let mut bytecode = data.get(p).copied().unwrap_or(0) as i32 & 0xF;
                let idelta_save = idelta;
                idelta = (ADAPTATION_TABLE[bytecode as usize] * idelta) >> 8;
                if idelta < 16 {
                    idelta = 16;
                }
                if bytecode & 8 != 0 {
                    bytecode -= 16;
                }
                let predict = ((samples[at(k - 1)] as i32 * ADAPT_COEFF1[bpred])
                    + (samples[at(k - 2)] as i32 * ADAPT_COEFF2[bpred]))
                    >> 8;
                let mut current = bytecode * idelta_save + predict;
                if current > 32767 {
                    current = 32767;
                } else if current < -32768 {
                    current = -32768;
                }
                samples[at(k)] = current as i16;
            }
            let mut stepindex = ima_stepindex;
            let mut prev = 0i32;
            for k in 2..spb {
                let p = k - 2;
                let bytecode = (data.get(p).copied().unwrap_or(0) as i32 >> 4) & 0xF;
                let step = IMA_STEP_SIZE[stepindex.clamp(0, 88) as usize];
                let mut current = prev;
                let mut diff = step >> 3;
                if bytecode & 1 != 0 {
                    diff += step >> 2;
                }
                if bytecode & 2 != 0 {
                    diff += step >> 1;
                }
                if bytecode & 4 != 0 {
                    diff += step;
                }
                if bytecode & 8 != 0 {
                    diff = -diff;
                }
                current += diff;
                if current > 32767 {
                    current = 32767;
                } else if current < -32768 {
                    current = -32768;
                }
                stepindex += IMA_INDEX_ADJUST[bytecode as usize];
                if stepindex < 0 {
                    stepindex = 0;
                } else if stepindex > 88 {
                    stepindex = 88;
                }
                prev = current;
                let mut n = samples[at(k)] as i32 + current;
                if n > 32767 {
                    n = 32767;
                } else if n < -32768 {
                    n = -32768;
                }
                samples[at(k)] = n as i16;
            }
            for i in 0..6 {
                let po = 8 + i * 4;
                let peak_pos = u16::from_le_bytes([hdr[po], hdr[po + 1]]) as usize;
                let revise = i16::from_le_bytes([hdr[po + 2], hdr[po + 3]]) as i32;
                if revise != 0 && peak_pos < spb {
                    let mut n = samples[at(peak_pos)] as i32 - revise;
                    if n > 32767 {
                        n = 32767;
                    } else if n < -32768 {
                        n = -32768;
                    }
                    samples[at(peak_pos)] = n as i16;
                }
            }
        }
        out_samples.extend_from_slice(&samples);
        pos += block_span;
    }
    if out_samples.is_empty() {
        return Err("empty TCWF stream".to_string());
    }
    Ok(Pcm16Buffer {
        sample_rate: frequency as u32,
        channels,
        samples: out_samples,
    })
}
