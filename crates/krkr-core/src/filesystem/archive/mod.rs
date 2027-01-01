//! XP3 container support (`crates/krkr-core/src/archive`).
//!
//! Mirrors `core/archive/XP3Archive.cpp`: the 11-byte magic header, chained
//! index blocks (raw or zlib-compressed), `File`/`info`/`segm`/`adlr` chunks,
//! UTF-16LE storage names and per-segment raw/zlib decoding.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use crate::filesystem::vfs::{FileReadAt, MemoryReadAt, ReadAt};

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

/// Locate the XP3 archive inside `source`, mirroring `TVPGetXP3ArchiveOffset`:
/// a plain archive starts with the 11-byte mark, while a Win32 executable/DLL
/// ("MZ" header) may carry an XP3 archive appended to it (the mark is searched
/// at 16-byte aligned offsets starting at 16, as used by e.g. `xp3enc.dll`).
pub fn find_xp3_offset(source: &dyn ReadAt) -> Option<u64> {
    let head = source.read_range(0, XP3_MAGIC.len()).ok()?;
    if is_xp3(&head) {
        return Some(0);
    }
    if head.len() >= 2 && &head[..2] == b"MZ" {
        const CHUNK: usize = 256 * 1024;
        let total = source.len();
        let mut offset: u64 = 16;
        while offset < total {
            let want = CHUNK.min((total - offset) as usize);
            let buf = source.read_range(offset, want).ok()?;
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

/// Inflate a zlib stream (used by XP3 compressed segments and PNG/GZ data).
pub fn inflate_zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    inflate_zlib_with_capacity(data, 0)
}

fn inflate_zlib_with_capacity(data: &[u8], capacity: usize) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::bufread::ZlibDecoder::new(data);
    let mut out = Vec::with_capacity(capacity);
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

pub struct Xp3Archive {
    source: Arc<dyn ReadAt>,
    entries: Vec<Xp3Entry>,
    lower_index: HashMap<String, usize, BuildHasherDefault<FxHasher>>,
    /// Lowercased directory prefixes (including trailing '/') of all entries.
    /// Used to skip archive mounts that cannot contain a prefixed lookup.
    dir_prefixes: HashSet<Box<[u8]>, BuildHasherDefault<FxHasher>>,
}

/// Fast non-cryptographic hasher for archive name lookups.
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h;
    }
}

/// True for non-ASCII chars in blocks with no lowercase mappings (CJK
/// ideographs, kana, hangul, CJK punctuation/symbols), letting archive lookups
/// skip the Unicode case tables for Japanese/Chinese file names.
#[inline]
fn is_caseless_wide(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF61..=0xFF9F
    )
}

/// Strip leading `./` and `/` (with backslashes treated as separators).
fn strip_name_prefix(name: &str) -> &str {
    let bytes = name.as_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len()
        && bytes[start] == b'.'
        && (bytes[start + 1] == b'/' || bytes[start + 1] == b'\\')
    {
        start += 2;
    }
    while start < bytes.len() && (bytes[start] == b'/' || bytes[start] == b'\\') {
        start += 1;
    }
    &name[start..]
}

/// Normalize an archive-internal name (separators, leading ./ and /) and
/// lowercase it into buf. Returns None when a char needs full Unicode case
/// mapping or the output does not fit; callers fall back to normalize_lower.
fn normalize_lower_into(name: &str, buf: &mut [u8]) -> Option<usize> {
    let mut len = 0usize;
    for c in strip_name_prefix(name).chars() {
        if c.is_ascii() {
            if len == buf.len() {
                return None;
            }
            buf[len] = if c == '\\' {
                b'/'
            } else {
                (c as u8).to_ascii_lowercase()
            };
            len += 1;
        } else if is_caseless_wide(c) {
            let n = c.len_utf8();
            if len + n > buf.len() {
                return None;
            }
            c.encode_utf8(&mut buf[len..]);
            len += n;
        } else {
            return None;
        }
    }
    Some(len)
}

fn normalize_lower(name: &str) -> String {
    let rest = strip_name_prefix(name);
    let mut out = String::with_capacity(rest.len());
    for c in rest.chars() {
        if c.is_ascii() {
            out.push((if c == '\\' {
                '/'
            } else {
                c.to_ascii_lowercase()
            }) as char);
        } else if is_caseless_wide(c) {
            out.push(c);
        } else {
            // Full Unicode lowercase for the whole separator-normalised name.
            let mut s = String::with_capacity(rest.len());
            for c in rest.chars() {
                s.push(if c == '\\' { '/' } else { c });
            }
            return s.to_lowercase();
        }
    }
    out
}

/// Normalize/lowercase `name` for archive index lookups using a stack buffer
/// when possible; the returned `&str` borrows either `stack` or `scratch`.
pub(crate) fn lower_key<'a>(
    name: &str,
    stack: &'a mut [u8; 256],
    scratch: &'a mut String,
) -> &'a str {
    if let Some(len) = normalize_lower_into(name, stack) {
        if let Ok(k) = std::str::from_utf8(&stack[..len]) {
            return k;
        }
    }
    *scratch = normalize_lower(name);
    scratch.as_str()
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
        let source: Arc<dyn ReadAt> = Arc::new(MemoryReadAt::new(data));
        let base =
            find_xp3_offset(source.as_ref()).ok_or_else(|| "not an XP3 archive (bad magic)".to_string())?;
        Self::parse(source, base)
    }

    /// Open an archive file backed by on-demand reads (no full-file copy in
    /// memory; mirrors the reference XP3 archive stream).
    pub fn open_file(path: &Path) -> Result<Self, String> {
        let source = FileReadAt::open(path)
            .map_err(|e| format!("cannot open {}: {}", path.display(), e))?;
        Self::open_source(Arc::new(source))
    }

    /// Open an archive from any random-access source (file, block cache,
    /// in-memory buffer, or a future web backend).
    pub fn open_source(source: Arc<dyn ReadAt>) -> Result<Self, String> {
        let base = find_xp3_offset(source.as_ref())
            .ok_or_else(|| "not an XP3 archive (bad magic)".to_string())?;
        Self::parse(source, base)
    }

    fn parse(source: Arc<dyn ReadAt>, file_base: u64) -> Result<Self, String> {
        let mut entries = Vec::new();
        let mut stream_pos = file_base + 11;
        loop {
            let ofs_bytes = source
                .read_range(stream_pos, 8)
                .map_err(|_| "truncated XP3 index offset".to_string())?;
            let index_ofs = file_base
                + read_u64(&ofs_bytes, 0)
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
                    let raw = inflate_zlib_with_capacity(&slice, rsize)?;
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
                    let off = sstart + i * 28;
                    let flags = read_u32(fdata, off).unwrap_or(0);
                    let compressed = match flags & 0x07 {
                        0 => false,
                        1 => true,
                        other => return Err(format!("unknown XP3 segment compression {}", other)),
                    };
                    // Segment starts are relative to the archive start (the
                    // XP3 mark), which is not 0 inside an MZ-embedded archive.
                    let seg_start = read_u64(fdata, off + 4)
                        .ok_or_else(|| "truncated XP3 segment".to_string())?
                        .checked_add(file_base)
                        .ok_or_else(|| "XP3 segment offset overflow".to_string())?;
                    let start = usize::try_from(seg_start)
                        .map_err(|_| "XP3 segment offset too large".to_string())?;
                    let seg_org = read_u64(fdata, off + 12)
                        .ok_or_else(|| "truncated XP3 segment".to_string())?;
                    let seg_arc = read_u64(fdata, off + 20)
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

        let mut lower_index: HashMap<String, usize, BuildHasherDefault<FxHasher>> =
            HashMap::with_capacity_and_hasher(entries.len(), BuildHasherDefault::default());
        let mut dir_prefixes: HashSet<Box<[u8]>, BuildHasherDefault<FxHasher>> =
            HashSet::with_capacity_and_hasher(entries.len(), BuildHasherDefault::default());
        for (i, e) in entries.iter().enumerate() {
            let key = normalize_lower(&e.name);
            for (pos, b) in key.bytes().enumerate() {
                if b == b'/' {
                    let prefix = &key.as_bytes()[..=pos];
                    if !dir_prefixes.contains(prefix) {
                        dir_prefixes.insert(prefix.into());
                    }
                }
            }
            lower_index.insert(key, i);
        }
        Ok(Xp3Archive {
            source,
            entries,
            lower_index,
            dir_prefixes,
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

    /// True when at least one entry lives under the given normalized
    /// (lowercased) directory prefix ending with '/'.
    pub fn has_dir_prefix_lower(&self, prefix: &str) -> bool {
        self.dir_prefixes.contains(prefix.as_bytes())
    }

    /// True when at least one entry lives under the given directory prefix
    /// (prefix ends with '/', compared case-insensitively).
    pub fn has_dir_prefix(&self, prefix: &str) -> bool {
        let mut stack = [0u8; 256];
        match normalize_lower_into(prefix, &mut stack) {
            Some(len) => self.dir_prefixes.contains(&stack[..len]),
            None => {
                let key = normalize_lower(prefix);
                self.dir_prefixes.contains(key.as_bytes())
            }
        }
    }

    pub fn find(&self, name: &str) -> Option<&Xp3Entry> {
        let mut stack = [0u8; 256];
        let idx = match normalize_lower_into(name, &mut stack) {
            Some(len) => {
                let key = match std::str::from_utf8(&stack[..len]) {
                    Ok(k) => k,
                    Err(_) => return None,
                };
                self.lower_index.get(key).copied()
            }
            None => {
                let key = normalize_lower(name);
                self.lower_index.get(key.as_str()).copied()
            }
        }?;
        self.entries.get(idx)
    }

    /// Look up an entry by an already normalized (lowercased) key, as produced
    /// by `lower_key`.
    pub fn find_lower(&self, key: &str) -> Option<&Xp3Entry> {
        let idx = self.lower_index.get(key).copied()?;
        self.entries.get(idx)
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
        let mut out = Vec::with_capacity(entry.org_size as usize);
        for seg in entry.segments.as_slice() {
            let size = usize::try_from(seg.arc_size)
                .map_err(|_| "XP3 segment size overflow".to_string())?;
            let bytes = self
                .source
                .read_range(seg.start as u64, size)
                .map_err(|_| "XP3 segment out of range".to_string())?;
            if seg.compressed {
                let start_len = out.len();
                let mut decoder = flate2::bufread::ZlibDecoder::new(bytes.as_slice());
                decoder
                    .read_to_end(&mut out)
                    .map_err(|e| format!("zlib inflate failed: {}", e))?;
                let got = (out.len() - start_len) as u64;
                if got != seg.org_size {
                    return Err(format!(
                        "XP3 segment size mismatch ({} != {})",
                        got, seg.org_size
                    ));
                }
            } else {
                if bytes.len() as u64 != seg.org_size {
                    return Err(format!(
                        "XP3 raw segment size mismatch ({} != {})",
                        bytes.len(),
                        seg.org_size
                    ));
                }
                out.extend_from_slice(&bytes);
            }
        }
        Ok(out)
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
                let raw = inflate_zlib_with_capacity(&bytes, seg.org_size as usize)?;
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
    fn normalize_lower_matches_unicode_fallback() {
        assert_eq!(normalize_lower("Sub\\Dir/File.TXT"), "sub/dir/file.txt");
        assert_eq!(normalize_lower("././A/B"), "a/b");
        assert_eq!(normalize_lower("/A/B"), "a/b");
        assert_eq!(normalize_lower("voice/ひよこ/カスタム_74.TJS"), "voice/ひよこ/カスタム_74.tjs");
        let mut buf = [0u8; 256];
        for s in ["Sub\\Dir/File.TXT", "voice/ひよこ/カスタム_74.TJS", "É", "Straße"] {
            let fast = normalize_lower_into(s, &mut buf)
                .map(|len| std::str::from_utf8(&buf[..len]).unwrap().to_string());
            if let Some(fast) = fast {
                assert_eq!(fast, normalize_lower(s), "fast path mismatch for {}", s);
            } else {
                assert_eq!(normalize_lower(s), s.to_lowercase(), "fallback mismatch for {}", s);
            }
        }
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

    /// Minimal XP3 with one raw entry ("test.txt" -> "hello world"), with
    /// all offsets relative to the archive start.
    fn minimal_xp3() -> Vec<u8> {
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
        xp3
    }

    #[test]
    fn parse_raw_index_and_read_segments() {
        let ar = Xp3Archive::open(minimal_xp3()).unwrap();
        assert!(ar.exists("test.txt"));
        assert!(!ar.exists("missing"));
        assert_eq!(ar.read("test.txt").unwrap(), b"hello world");
    }

    #[test]
    fn parse_mz_embedded_archive() {
        // A Win32 image ("MZ") with an XP3 archive appended at a 16-byte
        // aligned offset (xp3enc.dll style): index and segment offsets are
        // relative to the XP3 mark.
        let mut wrapped = vec![0u8; 32];
        wrapped[0] = b'M';
        wrapped[1] = b'Z';
        wrapped[16] = 0x90;
        wrapped.extend_from_slice(&minimal_xp3());
        let ar = Xp3Archive::open(wrapped).unwrap();
        assert!(ar.exists("test.txt"));
        assert_eq!(ar.read("test.txt").unwrap(), b"hello world");
    }
}
