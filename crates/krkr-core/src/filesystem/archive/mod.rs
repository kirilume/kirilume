//! XP3 container support (`crates/krkr-core/src/archive`).
//!
//! Mirrors `core/archive/XP3Archive.cpp`: the 11-byte magic header, chained
//! index blocks (raw or zlib-compressed), `File`/`info`/`segm`/`adlr` chunks,
//! UTF-16LE storage names and per-segment raw/zlib decoding.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const XP3_MAGIC: &[u8; 11] = b"XP3\r\n \n\x1a\x8b\x67\x01";

/// Archive backend supplied by a plugin (`TVPRegisterArchiveFormat`).
/// `find` resolves an in-archive name to its canonical stored name.
pub trait ArchiveBackend: Send + Sync {
    fn find(&self, name: &str) -> Option<String>;
    fn read(&self, name: &str) -> Option<Vec<u8>>;
}

/// Archive format opener: returns a backend when the data matches the format.
pub trait ArchiveFormat: Send + Sync {
    fn name(&self) -> &'static str;
    fn open(&self, data: &[u8]) -> Option<Box<dyn ArchiveBackend>>;
}

/// True when `bytes` starts with the XP3 signature.
pub fn is_xp3(bytes: &[u8]) -> bool {
    bytes.len() >= XP3_MAGIC.len() && &bytes[..XP3_MAGIC.len()] == XP3_MAGIC
}

/// Inflate a zlib stream (used by XP3 compressed segments and PNG/GZ data).
pub fn inflate_zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("zlib inflate failed: {}", e))?;
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Xp3Segment {
    pub compressed: bool,
    /// Offset in the archive file.
    pub start: usize,
    /// Uncompressed size.
    pub org_size: u64,
    /// Stored (possibly compressed) size.
    pub arc_size: u64,
}

/// Compact segment list: most archive entries have a single segment, so the
/// common case is stored inline without a per-entry Vec allocation.
#[derive(Clone, Debug)]
pub enum Xp3Segments {
    None,
    One(Xp3Segment),
    Many(Vec<Xp3Segment>),
}

impl Xp3Segments {
    fn from_vec(v: Vec<Xp3Segment>) -> Self {
        match v.len() {
            0 => Xp3Segments::None,
            1 => Xp3Segments::One(v.into_iter().next().unwrap()),
            _ => Xp3Segments::Many(v),
        }
    }

    pub fn as_slice(&self) -> &[Xp3Segment] {
        match self {
            Xp3Segments::None => &[],
            Xp3Segments::One(seg) => std::slice::from_ref(seg),
            Xp3Segments::Many(v) => v.as_slice(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Xp3Entry {
    pub name: String,
    pub org_size: u64,
    pub arc_size: u64,
    pub hash: u32,
    pub segments: Xp3Segments,
}

enum Xp3Source {
    Memory(Vec<u8>),
    File { file: RefCell<File>, len: u64 },
}

impl Xp3Source {
    fn len(&self) -> u64 {
        match self {
            Xp3Source::Memory(d) => d.len() as u64,
            Xp3Source::File { len, .. } => *len,
        }
    }

    fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let end = offset
            .checked_add(size as u64)
            .ok_or_else(|| "XP3 read size overflow".to_string())?;
        if end > self.len() {
            return Err("XP3 read out of range".to_string());
        }
        match self {
            Xp3Source::Memory(d) => Ok(d[offset as usize..end as usize].to_vec()),
            Xp3Source::File { file, .. } => {
                let mut f = file.borrow_mut();
                f.seek(SeekFrom::Start(offset))
                    .map_err(|e| format!("XP3 seek failed: {}", e))?;
                let mut buf = vec![0u8; size];
                f.read_exact(&mut buf)
                    .map_err(|e| format!("XP3 read failed: {}", e))?;
                Ok(buf)
            }
        }
    }
}

pub struct Xp3Archive {
    source: Xp3Source,
    entries: Vec<Xp3Entry>,
    lower_index: HashMap<String, usize>,
}

fn normalize(name: &str) -> String {
    let mut s = name.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    while let Some(rest) = s.strip_prefix('/') {
        s = rest.to_string();
    }
    s
}

fn read_u16(d: &[u8], off: usize) -> Option<u16> {
    let b = d.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64(d: &[u8], off: usize) -> Option<u64> {
    let b = d.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

/// Find the next chunk named `name` at or after `*pos`, returning
/// `(payload_start, payload_size)` inside `data`.
fn find_chunk(data: &[u8], name: &[u8; 4], pos: &mut usize) -> Option<(usize, usize)> {
    while *pos + 12 <= data.len() {
        let found = data.get(*pos..*pos + 4) == Some(name.as_slice());
        let size = read_u64(data, *pos + 4)? as usize;
        let start = *pos + 12;
        let end = start.checked_add(size)?;
        if end > data.len() {
            return None;
        }
        *pos = end;
        if found {
            return Some((start, size));
        }
    }
    None
}

impl Xp3Archive {
    pub fn open(data: Vec<u8>) -> Result<Self, String> {
        if !is_xp3(&data) {
            return Err("not an XP3 archive (bad magic)".to_string());
        }
        Self::parse(Xp3Source::Memory(data))
    }

    /// Open an archive file backed by on-demand reads (no full-file copy in
    /// memory; mirrors the reference XP3 archive stream).
    pub fn open_file(path: &Path) -> Result<Self, String> {
        let file = File::open(path)
            .map_err(|e| format!("cannot open {}: {}", path.display(), e))?;
        let len = file
            .metadata()
            .map_err(|e| format!("cannot stat {}: {}", path.display(), e))?
            .len();
        let source = Xp3Source::File {
            file: RefCell::new(file),
            len,
        };
        let magic = source
            .read_range(0, XP3_MAGIC.len())
            .map_err(|_| "not an XP3 archive (too short)".to_string())?;
        if !is_xp3(&magic) {
            return Err("not an XP3 archive (bad magic)".to_string());
        }
        Self::parse(source)
    }

    fn parse(source: Xp3Source) -> Result<Self, String> {
        let mut entries = Vec::new();
        let mut stream_pos = 11u64;
        loop {
            let ofs_bytes = source
                .read_range(stream_pos, 8)
                .map_err(|_| "truncated XP3 index offset".to_string())?;
            let index_ofs = read_u64(&ofs_bytes, 0)
                .ok_or_else(|| "truncated XP3 index offset".to_string())?
                as u64;
            let flag = source
                .read_range(index_ofs, 1)
                .map_err(|_| "XP3 index offset out of range".to_string())?[0];
            let method = flag & 0x07;
            let cont = flag & 0x80 != 0;
            let (index_data, next_stream_pos) = match method {
                0 => {
                    let hdr = source
                        .read_range(index_ofs + 1, 8)
                        .map_err(|_| "truncated XP3 index size".to_string())?;
                    let size = read_u64(&hdr, 0)
                        .ok_or_else(|| "truncated XP3 index size".to_string())?
                        as usize;
                    let start = index_ofs + 9;
                    let end = start
                        .checked_add(size as u64)
                        .ok_or_else(|| "XP3 index size overflow".to_string())?;
                    let slice = source
                        .read_range(start, size)
                        .map_err(|_| "truncated XP3 index data".to_string())?;
                    (slice, end)
                }
                1 => {
                    let hdr = source
                        .read_range(index_ofs + 1, 16)
                        .map_err(|_| "truncated XP3 compressed index size".to_string())?;
                    let csize = read_u64(&hdr, 0)
                        .ok_or_else(|| "truncated XP3 compressed index size".to_string())?
                        as usize;
                    let rsize = read_u64(&hdr, 8)
                        .ok_or_else(|| "truncated XP3 raw index size".to_string())?
                        as usize;
                    let start = index_ofs + 17;
                    let end = start
                        .checked_add(csize as u64)
                        .ok_or_else(|| "XP3 index size overflow".to_string())?;
                    let slice = source
                        .read_range(start, csize)
                        .map_err(|_| "truncated XP3 compressed index".to_string())?;
                    let raw = inflate_zlib(&slice)?;
                    if raw.len() != rsize {
                        return Err(format!(
                            "XP3 index size mismatch ({} != {})",
                            raw.len(),
                            rsize
                        ));
                    }
                    (raw, end)
                }
                other => return Err(format!("unknown XP3 index compression {}", other)),
            };

            // Walk File chunks in this index block.
            let mut pos = 0usize;
            while let Some((fstart, fsize)) = find_chunk(&index_data, b"File", &mut pos) {
                let fdata = &index_data[fstart..fstart + fsize];
                let mut ipos = 0usize;
                let Some((istart, _isize)) = find_chunk(fdata, b"info", &mut ipos) else {
                    return Err("XP3 File chunk without info".to_string());
                };
                let info = &fdata[istart..];
                let org_size = read_u64(info, 4).ok_or_else(|| "truncated XP3 info".to_string())?;
                let arc_size = read_u64(info, 12).ok_or_else(|| "truncated XP3 info".to_string())?;
                let name_len =
                    read_u16(info, 20).ok_or_else(|| "truncated XP3 info".to_string())? as usize;
                let name_bytes = info
                    .get(22..22 + name_len * 2)
                    .ok_or_else(|| "truncated XP3 file name".to_string())?;
                let units: Vec<u16> = name_bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let name = String::from_utf16_lossy(&units);

                let mut spos = 0usize;
                let Some((sstart, ssize)) = find_chunk(fdata, b"segm", &mut spos) else {
                    return Err("XP3 File chunk without segm".to_string());
                };
                let mut segments = Vec::new();
                for i in 0..ssize / 28 {
                    let base = sstart + i * 28;
                    let flags = read_u32(fdata, base).unwrap_or(0);
                    let compressed = match flags & 0x07 {
                        0 => false,
                        1 => true,
                        other => return Err(format!("unknown XP3 segment compression {}", other)),
                    };
                    let start = read_u64(fdata, base + 4)
                        .ok_or_else(|| "truncated XP3 segment".to_string())?
                        as usize;
                    let seg_org = read_u64(fdata, base + 12)
                        .ok_or_else(|| "truncated XP3 segment".to_string())?;
                    let seg_arc = read_u64(fdata, base + 20)
                        .ok_or_else(|| "truncated XP3 segment".to_string())?;
                    segments.push(Xp3Segment {
                        compressed,
                        start,
                        org_size: seg_org,
                        arc_size: seg_arc,
                    });
                }

                let mut apos = 0usize;
                let hash = find_chunk(fdata, b"adlr", &mut apos)
                    .and_then(|(astart, _)| read_u32(fdata, astart))
                    .unwrap_or(0);
                entries.push(Xp3Entry {
                    name,
                    org_size,
                    arc_size,
                    hash,
                    segments: Xp3Segments::from_vec(segments),
                });
            }

            if !cont {
                break;
            }
            stream_pos = next_stream_pos;
        }

        let mut lower_index: HashMap<String, usize> =
            HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            lower_index.insert(normalize(&e.name).to_lowercase(), i);
        }
        Ok(Xp3Archive {
            source,
            entries,
            lower_index,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Xp3Entry] {
        &self.entries
    }

    pub fn find(&self, name: &str) -> Option<&Xp3Entry> {
        let key = normalize(name).to_lowercase();
        self.lower_index
            .get(&key)
            .and_then(|&i| self.entries.get(i))
    }

    pub fn exists(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let e = self
            .find(name)
            .ok_or_else(|| format!("storage '{}' not found in archive", name))?;
        self.read_entry(e)
    }

    pub fn read_entry(&self, entry: &Xp3Entry) -> Result<Vec<u8>, String> {
        self.read_entry_filtered(entry, |_, _, _| Ok(()))
    }

    /// Read an entry segment by segment, invoking `filter(file_hash, offset,
    /// chunk)` for every segment before appending it to the output. Mirrors
    /// `tTVPXP3ArchiveStream::Read` which runs the extraction filter on each
    /// chunk read in uncompressed stream coordinates.
    pub fn read_entry_filtered<F>(
        &self,
        entry: &Xp3Entry,
        mut filter: F,
    ) -> Result<Vec<u8>, String>
    where
        F: FnMut(u32, u64, &mut Vec<u8>) -> Result<(), String>,
    {
        let mut out = Vec::with_capacity(entry.org_size as usize);
        let mut offset: u64 = 0;
        for seg in entry.segments.as_slice() {
            let size = usize::try_from(seg.arc_size)
                .map_err(|_| "XP3 segment size overflow".to_string())?;
            let bytes = self
                .source
                .read_range(seg.start as u64, size)
                .map_err(|_| "XP3 segment out of range".to_string())?;
            let mut chunk = if seg.compressed {
                let raw = inflate_zlib(&bytes)?;
                if raw.len() as u64 != seg.org_size {
                    return Err(format!(
                        "XP3 segment size mismatch ({} != {})",
                        raw.len(),
                        seg.org_size
                    ));
                }
                raw
            } else {
                if bytes.len() as u64 != seg.org_size {
                    return Err(format!(
                        "XP3 raw segment size mismatch ({} != {})",
                        bytes.len(),
                        seg.org_size
                    ));
                }
                bytes
            };
            let chunk_len = chunk.len() as u64;
            filter(entry.hash, offset, &mut chunk)?;
            out.extend_from_slice(&chunk);
            offset += chunk_len;
        }
        Ok(out)
    }
}

// Legacy view kept for callers that only need header validation / raw access.
pub struct Xp3View<'a> {
    data: &'a [u8],
}

impl<'a> Xp3View<'a> {
    pub fn open(data: &'a [u8]) -> Result<Self, String> {
        if !is_xp3(data) {
            return Err("not an XP3 archive (bad magic)".to_string());
        }
        Ok(Xp3View { data })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn raw(&self) -> &'a [u8] {
        self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn magic_detection() {
        assert!(is_xp3(XP3_MAGIC));
        assert!(!is_xp3(b"not xp3"));
    }

    #[test]
    fn zlib_roundtrip() {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(b"hello xp3").unwrap();
        let compressed = enc.finish().unwrap();
        assert_eq!(inflate_zlib(&compressed).unwrap(), b"hello xp3");
    }

    fn chunk(name: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(name);
        v.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn parse_raw_index_and_read_segments() {
        // Build a minimal XP3 with one raw file.
        let content = b"hello world";
        let file_data_off = 11 + 8; // after magic + index offset
        // info: flags, org, arc, name_len, UTF-16LE name
        let mut info = Vec::new();
        info.extend_from_slice(&0u32.to_le_bytes());
        info.extend_from_slice(&(content.len() as u64).to_le_bytes());
        info.extend_from_slice(&(content.len() as u64).to_le_bytes());
        let name: Vec<u16> = "test.txt".encode_utf16().collect();
        info.extend_from_slice(&(name.len() as u16).to_le_bytes());
        for u in &name {
            info.extend_from_slice(&u.to_le_bytes());
        }
        let mut segm = Vec::new();
        segm.extend_from_slice(&0u32.to_le_bytes());
        segm.extend_from_slice(&(file_data_off as u64).to_le_bytes());
        segm.extend_from_slice(&(content.len() as u64).to_le_bytes());
        segm.extend_from_slice(&(content.len() as u64).to_le_bytes());
        let mut file_payload = Vec::new();
        file_payload.extend(chunk(b"info", &info));
        file_payload.extend(chunk(b"segm", &segm));
        file_payload.extend(chunk(b"adlr", &0u32.to_le_bytes()));
        let index = chunk(b"File", &file_payload);

        let mut xp3 = Vec::new();
        xp3.extend_from_slice(XP3_MAGIC);
        let index_off = (11 + 8 + content.len()) as u64;
        xp3.extend_from_slice(&index_off.to_le_bytes());
        xp3.extend_from_slice(content);
        // raw index: flag 0, size
        xp3.push(0u8);
        xp3.extend_from_slice(&(index.len() as u64).to_le_bytes());
        xp3.extend_from_slice(&index);

        let ar = Xp3Archive::open(xp3).unwrap();
        assert!(ar.exists("test.txt"));
        assert!(!ar.exists("missing"));
        assert_eq!(ar.read("test.txt").unwrap(), b"hello world");
    }
}
