//! Minimal XP3 index scan used during game detection: answer "which archive
//! contains startup.tjs?" without extracting entries. Handles chained raw or
//! zlib-compressed index blocks and mirrors krkr-core's archive layout
//! (11-byte magic, `File` chunks, `info` chunk with UTF-16LE entry names).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::engine::XP3_MAGIC;

/// Offset of the XP3 archive inside `path`: 0 for a plain archive, or the
/// first 16-byte aligned mark after the header of a Win32 image ("MZ", e.g.
/// `xp3enc.dll`). Mirrors `TVPGetXP3ArchiveOffset` in the reference engine.
pub fn xp3_archive_offset(path: &Path) -> Option<u64> {
    let Ok(file) = std::fs::File::open(path) else {
        return None;
    };
    let mut reader = std::io::BufReader::new(file);
    let len = reader.seek(SeekFrom::End(0)).ok()?;
    if len < XP3_MAGIC.len() as u64 {
        return None;
    }
    let head = read_at(&mut reader, 0, XP3_MAGIC.len())?;
    if head.as_slice() == XP3_MAGIC {
        return Some(0);
    }
    if head[0] == b'M' && head[1] == b'Z' {
        const CHUNK: usize = 256 * 1024;
        let mut offset = 16u64;
        while offset < len {
            let want = CHUNK.min((len - offset) as usize);
            let Some(buf) = read_at(&mut reader, offset, want) else {
                return None;
            };
            let mut p = 0usize;
            while p + XP3_MAGIC.len() <= buf.len() {
                if &buf[p..p + XP3_MAGIC.len()] == XP3_MAGIC {
                    return Some(offset + p as u64);
                }
                p += 16;
            }
            if buf.len() < CHUNK {
                break;
            }
            offset += CHUNK as u64;
        }
    }
    None
}

/// True when the XP3 archive at `path` has an entry named `wanted`
/// (case-insensitive, e.g. `"startup.tjs"`). Malformed archives yield false.
pub fn xp3_contains_entry(path: &Path, wanted: &str) -> bool {
    let Some(base) = xp3_archive_offset(path) else {
        return false;
    };
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut reader = std::io::BufReader::new(file);
    let Ok(len) = reader.seek(SeekFrom::End(0)) else {
        return false;
    };
    let wanted = wanted.to_ascii_lowercase();
    let mut stream_pos = base + XP3_MAGIC.len() as u64;
    loop {
        let Some(ofs_bytes) = read_at(&mut reader, stream_pos, 8) else {
            return false;
        };
        let index_ofs = base + u64::from_le_bytes(ofs_bytes.try_into().unwrap());
        if index_ofs >= len {
            return false;
        }
        let Some(flag_bytes) = read_at(&mut reader, index_ofs, 1) else {
            return false;
        };
        let flag = flag_bytes[0];
        let method = flag & 0x07;
        let cont = flag & 0x80 != 0;
        let (index_data, next_stream_pos) = match method {
            0 => {
                let Some(hdr) = read_at(&mut reader, index_ofs + 1, 8) else {
                    return false;
                };
                let size = u64::from_le_bytes(hdr.try_into().unwrap()) as usize;
                let Some(data) = read_at(&mut reader, index_ofs + 9, size) else {
                    return false;
                };
                (data, index_ofs + 9 + size as u64)
            }
            1 => {
                let Some(hdr) = read_at(&mut reader, index_ofs + 1, 16) else {
                    return false;
                };
                let csize = u64::from_le_bytes(hdr[..8].try_into().unwrap()) as usize;
                let rsize = u64::from_le_bytes(hdr[8..].try_into().unwrap()) as usize;
                let Some(comp) = read_at(&mut reader, index_ofs + 17, csize) else {
                    return false;
                };
                let mut raw = Vec::with_capacity(rsize.min(64 * 1024 * 1024));
                if flate2::read::ZlibDecoder::new(&comp[..])
                    .read_to_end(&mut raw)
                    .is_err()
                {
                    return false;
                }
                (raw, index_ofs + 17 + csize as u64)
            }
            _ => return false,
        };
        if index_has_entry(&index_data, &wanted) {
            return true;
        }
        if !cont {
            return false;
        }
        stream_pos = next_stream_pos;
    }
}

fn read_at(reader: &mut (impl Read + Seek), pos: u64, size: usize) -> Option<Vec<u8>> {
    reader.seek(SeekFrom::Start(pos)).ok()?;
    let mut buf = vec![0u8; size];
    reader.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Walk `File` chunks of one index block looking for an `info` entry name.
fn index_has_entry(index_data: &[u8], wanted_lower: &str) -> bool {
    let mut pos = 0usize;
    while let Some((file_payload, payload_size)) = next_chunk(index_data, &mut pos) {
        if &index_data[file_payload - 12..file_payload - 8] != b"File" {
            continue;
        }
        let file = &index_data[file_payload..file_payload + payload_size];
        let mut ipos = 0usize;
        while let Some((info_start, info_size)) = next_chunk(file, &mut ipos) {
            if &file[info_start - 12..info_start - 8] != b"info" || info_size < 22 {
                continue;
            }
            let info = &file[info_start..info_start + info_size];
            let name_len = u16::from_le_bytes([info[20], info[21]]) as usize;
            let Some(name_bytes) = info.get(22..22 + name_len * 2) else {
                continue;
            };
            let units: Vec<u16> = name_bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            if String::from_utf16_lossy(&units).to_ascii_lowercase() == wanted_lower {
                return true;
            }
        }
    }
    false
}

/// Chunk framing: 4-byte name + u64 LE size + payload. Returns
/// `(payload_start, payload_size)` and advances `*pos` past the chunk.
fn next_chunk(data: &[u8], pos: &mut usize) -> Option<(usize, usize)> {
    while *pos + 12 <= data.len() {
        let size = u64::from_le_bytes(data.get(*pos + 4..*pos + 12)?.try_into().ok()?) as usize;
        let start = *pos + 12;
        let end = start.checked_add(size)?;
        if end > data.len() {
            return None;
        }
        *pos = end;
        return Some((start, size));
    }
    None
}
