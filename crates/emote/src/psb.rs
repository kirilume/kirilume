//! PSB container reader for the shared E-mote core (shared by krkr and
//! artemis). Ported from `engine/common/emote/psb_reader.h/.cpp`.
//!
//! Container facts: v1..v4 header layout, name-trie/string/chunk tables,
//! type-byte encoding, bound checks, known-seed E-mote decryption and the
//! BC3/DXT5 software decoder.

// PSB type bytes / reference names intentionally stay close to the C++ core.
#![allow(non_snake_case)]

/// PSB object type bytes (the on-disk PSBData type tag set). A newtype keeps
/// the C++ `Kind(byte)` cast semantics for unknown bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Kind(pub u8);

#[allow(non_upper_case_globals)]
impl Kind {
    pub const None: Kind = Kind(0x00);
    pub const Null: Kind = Kind(0x01);
    pub const False: Kind = Kind(0x02);
    pub const True: Kind = Kind(0x03);
    /// .. NumberN8 = 0x0C (width = kind - 0x04)
    pub const NumberN0: Kind = Kind(0x04);
    pub const NumberN8: Kind = Kind(0x0C);
    /// .. ArrayN8 = 0x14 (count width = kind - 0x0C)
    pub const ArrayN1: Kind = Kind(0x0D);
    pub const ArrayN8: Kind = Kind(0x14);
    /// .. StringN4 = 0x18 (width = kind - 0x14)
    pub const StringN1: Kind = Kind(0x15);
    pub const StringN4: Kind = Kind(0x18);
    /// .. ResourceN4 = 0x1C (regular chunk, width = kind - 0x18)
    pub const ResourceN1: Kind = Kind(0x19);
    pub const ResourceN4: Kind = Kind(0x1C);
    pub const Float0: Kind = Kind(0x1D);
    pub const Float: Kind = Kind(0x1E);
    pub const Double: Kind = Kind(0x1F);
    /// object list: [array of relative child offsets]
    pub const List: Kind = Kind(0x20);
    /// object dictionary: [names array][offsets array]
    pub const Objects: Kind = Kind(0x21);
    /// .. ExtraChunkN4 = 0x25 (extra chunks, v4)
    pub const ExtraChunkN1: Kind = Kind(0x22);
    pub const ExtraChunkN4: Kind = Kind(0x25);

    pub const fn from_u8(v: u8) -> Kind {
        Kind(v)
    }
    pub const fn as_u8(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Debug, Default)]
pub struct Header {
    pub version: u16,
    pub encrypt: u16,
    pub header_length: u32,
    pub offset_names: u32,
    pub offset_strings: u32,
    pub offset_strings_data: u32,
    pub offset_chunk_offsets: u32,
    pub offset_chunk_lengths: u32,
    pub offset_chunk_data: u32,
    pub offset_entries: u32,
    pub checksum: Option<u32>,
    pub offset_extra_chunk_offsets: Option<u32>,
    pub offset_extra_chunk_lengths: Option<u32>,
    pub offset_extra_chunk_data: Option<u32>,
}

/// Seeded keystream of the retail E-mote PSB cipher (XOR stream).
#[derive(Clone, Copy, Debug, Default)]
pub struct PsbCipher {
    pub key: [u32; 4],
    pub v: u32,
}

impl PsbCipher {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn init(&mut self, seed: u32) {
        self.key[0] = 0x075BCD15;
        self.key[1] = 0x159A55E5;
        self.key[2] = 0x1F123BB5;
        self.key[3] = seed;
        self.v = 0;
    }
    pub fn next(&mut self) -> u8 {
        if self.v == 0 {
            let b = self.key[3];
            let a = self.key[0] ^ (self.key[0] << 11);
            self.key[0] = self.key[1];
            self.key[1] = self.key[2];
            let cc = a ^ b ^ ((a ^ (b >> 11)) >> 8);
            self.key[2] = b;
            self.key[3] = cc;
            self.v = cc;
        }
        let r = (self.v & 0xff) as u8;
        self.v >>= 8;
        r
    }
    pub fn xor_bytes(&mut self, data: &mut [u8]) {
        for b in data.iter_mut() {
            *b ^= self.next();
        }
    }
}

/// Seeds for E-mote-encrypted PSB files, keyed by the project they were
/// recovered from. Unknown projects may add theirs.
pub const EMOTE_DECRYPT_SEEDS: &[(&str, u32)] = &[("甜蜜女友3", 0x02F0AF34)];

fn rd_u16(p: &[u8]) -> u16 {
    u16::from(p[0]) | (u16::from(p[1]) << 8)
}
fn rd_u32(p: &[u8]) -> u32 {
    u32::from(p[0])
        | (u32::from(p[1]) << 8)
        | (u32::from(p[2]) << 16)
        | (u32::from(p[3]) << 24)
}
/// Reads `w` little-endian compact bytes (w <= 8).
fn rd_compact(p: &[u8], w: usize) -> u64 {
    let mut v: u64 = 0;
    for i in 0..w {
        v |= (p[i] as u64) << (8 * i);
    }
    v
}
fn adler32(p: &[u8]) -> u32 {
    const KMOD: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in p {
        a = (a + byte as u32) % KMOD;
        b = (b + a) % KMOD;
    }
    (b << 16) | a
}

/// Try every candidate seed on `buf`'s header words (file bytes 8..56).
/// Returns true and patches the words in place when a seed's decryption
/// satisfies the header adler32 (bytes 8..40 + 44..56 == checksum word at 40).
fn header_looks_encrypted(data: &[u8]) -> bool {
    let version = rd_u16(&data[4..6]);
    let offset_encrypt = rd_u32(&data[8..12]);
    let offset_names = rd_u32(&data[12..16]);
    offset_encrypt > 56 + 16
        || offset_names == 0
        || (version > 1 && offset_encrypt != offset_names && offset_encrypt != 0)
}

fn try_emote_decrypt(buf: &mut [u8]) -> bool {
    if buf.len() < 56 {
        return false;
    }
    let check = |buf: &[u8]| -> bool {
        let mut payload = [0u8; 44];
        payload[..32].copy_from_slice(&buf[8..40]);
        payload[32..].copy_from_slice(&buf[44..56]);
        adler32(&payload) == rd_u32(&buf[40..44])
    };
    for &(_game, seed) in EMOTE_DECRYPT_SEEDS {
        let mut c = PsbCipher::new();
        c.init(seed);
        c.xor_bytes(&mut buf[8..56]);
        if check(buf) {
            return true;
        }
        // not this seed: undo and try the next candidate
        let mut rc = PsbCipher::new();
        rc.init(seed);
        rc.xor_bytes(&mut buf[8..56]);
    }
    false
}

/// PSB container reader. Owns its input bytes.
#[derive(Clone, Debug, Default)]
pub struct PsbReader {
    data: Vec<u8>,
    header: Header,
    names: Vec<String>,
    strings: Vec<String>,
    chunk_offsets: Vec<u32>,
    chunk_lengths: Vec<u32>,
    extra_chunk_offsets: Vec<u32>,
    extra_chunk_lengths: Vec<u32>,
}

impl PsbReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses the container; returns Err on structural problems (bad magic,
    /// unsupported version, checksum mismatch, tables outside the file).
    /// `verify_header_checksum=false` matches the krkr loader, which never
    /// validated the header checksum (some retail E-mote files ship a v4
    /// header whose extra-chunk words stay encrypted).
    pub fn load(&mut self, data: &[u8], verify_header_checksum: bool) -> Result<(), String> {
        self.data = data.to_vec();
        self.header = Header::default();
        self.names.clear();
        self.strings.clear();
        self.chunk_offsets.clear();
        self.chunk_lengths.clear();
        self.extra_chunk_offsets.clear();
        self.extra_chunk_lengths.clear();

        let size = self.data.len();
        if size < 56 {
            return Err("psb: file too small".into());
        }
        if &self.data[0..4] != b"PSB\0" {
            return Err("psb: bad magic".into());
        }

        self.header.version = rd_u16(&self.data[4..6]);
        self.header.encrypt = rd_u16(&self.data[6..8]);
        let version = self.header.version;
        let hl: u32 = if version >= 4 {
            56
        } else if version >= 3 {
            44
        } else {
            40
        };
        if !(1..=4).contains(&version) {
            return Err("psb: unsupported version".into());
        }
        if self.header.encrypt & 1 != 0 && header_looks_encrypted(&self.data) {
            // E-mote retail encryption — XOR the 12 header words
            // (file bytes 8..56) with a per-game seeded keystream; the adler32
            // header checksum validates the candidate. On success the normal
            // parse below reads the decrypted header.
            if !try_emote_decrypt(&mut self.data) {
                return Err("psb: encrypted body (no known E-mote seed)".into());
            }
        }

        self.header.header_length = rd_u32(&self.data[8..12]);
        self.header.offset_names = rd_u32(&self.data[12..16]);
        self.header.offset_strings = rd_u32(&self.data[16..20]);
        self.header.offset_strings_data = rd_u32(&self.data[20..24]);
        self.header.offset_chunk_offsets = rd_u32(&self.data[24..28]);
        self.header.offset_chunk_lengths = rd_u32(&self.data[28..32]);
        self.header.offset_chunk_data = rd_u32(&self.data[32..36]);
        self.header.offset_entries = rd_u32(&self.data[36..40]);
        if version >= 3 {
            self.header.checksum = Some(rd_u32(&self.data[40..44]));
            if verify_header_checksum {
                // adler32 over the header payload (bytes 8..40 [+44..56 for v4]).
                let mut payload: Vec<u8> = Vec::with_capacity(44);
                payload.extend_from_slice(&self.data[8..40]);
                if version >= 4 {
                    payload.extend_from_slice(&self.data[44..56]);
                }
                if adler32(&payload) != self.header.checksum.unwrap_or(0) {
                    return Err("psb: header checksum mismatch".into());
                }
            }
        }
        if version >= 4 {
            self.header.offset_extra_chunk_offsets = Some(rd_u32(&self.data[44..48]));
            self.header.offset_extra_chunk_lengths = Some(rd_u32(&self.data[48..52]));
            self.header.offset_extra_chunk_data = Some(rd_u32(&self.data[52..56]));
        }
        // Version 2 has no header-length field: bytes 8..12 hold offsetEncrypt
        // (unused for v2, e.g. `4` in some retail PSBs). Only v3/v4 carry the
        // real header length.
        if version >= 3 && self.header.header_length != 0 && self.header.header_length != hl {
            return Err("psb: unexpected header length".into());
        }
        for o in [
            self.header.offset_names,
            self.header.offset_strings,
            self.header.offset_strings_data,
            self.header.offset_chunk_offsets,
            self.header.offset_chunk_lengths,
            self.header.offset_chunk_data,
            self.header.offset_entries,
        ] {
            if o as usize > size {
                return Err("psb: table offset out of range".into());
            }
        }

        // Names: v1 = C-string table indexed by a relative-offset array stored
        // at the field newer versions use for the header length; v2+ = the
        // charset/namesData/nameIndexes trie.
        if version == 1 {
            let mut names_off = self.header.header_length;
            if names_off as usize >= size {
                names_off = 40; // v1 header length
            }
            let (cw, cnt, ew, ent) = self
                .parse_array_head(names_off)
                .ok_or_else(|| "psb: v1 name indexes".to_string())?;
            let _ = cw;
            self.names.reserve(cnt);
            for i in 0..cnt {
                let rel = rd_compact(&self.data[ent + i * ew..], ew);
                let pos = u64::from(self.header.offset_names) + rel;
                if pos >= size as u64 {
                    return Err("psb: v1 name offset oob".into());
                }
                let mut e = pos as usize;
                while e < size && self.data[e] != 0 {
                    e += 1;
                }
                self.names
                    .push(String::from_utf8_lossy(&self.data[pos as usize..e]).into_owned());
            }
        } else {
            let mut cursor = self.header.offset_names;
            // The names section stores three consecutive plain arrays.
            let (_cw, cnt, ew, ent) = self
                .parse_array_head(cursor)
                .ok_or_else(|| "psb: charset".to_string())?;
            let mut charset: Vec<u32> = Vec::with_capacity(cnt);
            for i in 0..cnt {
                charset.push(rd_compact(&self.data[ent + i * ew..], ew) as u32);
            }
            cursor = (ent + cnt * ew) as u32;
            let (_cw, cnt, ew, ent) = self
                .parse_array_head(cursor)
                .ok_or_else(|| "psb: namesData".to_string())?;
            let mut names_data: Vec<u32> = Vec::with_capacity(cnt);
            for i in 0..cnt {
                names_data.push(rd_compact(&self.data[ent + i * ew..], ew) as u32);
            }
            cursor = (ent + cnt * ew) as u32;
            let (_cw, cnt, ew, ent) = self
                .parse_array_head(cursor)
                .ok_or_else(|| "psb: nameIndexes".to_string())?;
            let mut name_indexes: Vec<u32> = Vec::with_capacity(cnt);
            for i in 0..cnt {
                name_indexes.push(rd_compact(&self.data[ent + i * ew..], ew) as u32);
            }
            self.names.reserve(name_indexes.len());
            for idx in name_indexes {
                if idx as usize >= names_data.len() {
                    return Err("psb: name index oob".into());
                }
                let mut cur = names_data[idx as usize];
                let mut rev: Vec<u8> = Vec::new();
                while cur != 0 {
                    if cur as usize >= names_data.len() {
                        return Err("psb: name trie oob".into());
                    }
                    // The name is recovered walking back through names_data; a
                    // node pointing at itself / a cycle would never reach 0 and
                    // push_back would exhaust memory. A chain cannot be longer
                    // than the table itself.
                    if rev.len() >= names_data.len() {
                        return Err("psb: name trie cycle".into());
                    }
                    let code = names_data[cur as usize];
                    if code as usize >= charset.len() {
                        return Err("psb: charset index oob".into());
                    }
                    let byte = cur.wrapping_sub(charset[code as usize]);
                    rev.push((byte & 0xFF) as u8);
                    cur = code;
                }
                rev.reverse();
                self.names.push(String::from_utf8_lossy(&rev).into_owned());
            }
        }

        // Strings table.
        {
            let offs = self
                .array_values(self.header.offset_strings)
                .ok_or_else(|| "psb: strings".to_string())?;
            self.strings.reserve(offs.len());
            for o in offs {
                let s = self.header.offset_strings_data as u64 + u64::from(o);
                if s >= size as u64 {
                    return Err("psb: string offset oob".into());
                }
                let mut e = s as usize;
                while e < size && self.data[e] != 0 {
                    e += 1;
                }
                self.strings
                    .push(String::from_utf8_lossy(&self.data[s as usize..e]).into_owned());
            }
        }

        // Chunk tables.
        let read_table = |data: &[u8], off: u32| -> Option<Vec<u32>> {
            let (_cw, cnt, ew, ent) = Self::parse_array_head_impl(data, off)?;
            let mut out = Vec::with_capacity(cnt);
            for i in 0..cnt {
                out.push(rd_compact(&data[ent + i * ew..], ew) as u32);
            }
            Some(out)
        };
        self.chunk_offsets = read_table(&self.data, self.header.offset_chunk_offsets)
            .ok_or_else(|| "psb: chunks".to_string())?;
        self.chunk_lengths = read_table(&self.data, self.header.offset_chunk_lengths)
            .ok_or_else(|| "psb: chunk lens".to_string())?;
        if self.chunk_offsets.len() != self.chunk_lengths.len() {
            return Err("psb: chunk mismatch".into());
        }
        if version >= 4 {
            if let Some(xoff) = self.header.offset_extra_chunk_offsets {
                if (xoff as usize) < self.data.len() {
                    match read_table(&self.data, xoff) {
                        Some(v) => self.extra_chunk_offsets = v,
                        None => {
                            if verify_header_checksum {
                                return Err("psb: xchunks".into());
                            }
                            self.extra_chunk_offsets.clear();
                        }
                    }
                    match read_table(&self.data, self.header.offset_extra_chunk_lengths.unwrap_or(0)) {
                        Some(v) => self.extra_chunk_lengths = v,
                        None => {
                            if verify_header_checksum {
                                return Err("psb: xchunk lens".into());
                            }
                            self.extra_chunk_lengths.clear();
                        }
                    }
                    if self.extra_chunk_offsets.len() != self.extra_chunk_lengths.len() {
                        if verify_header_checksum {
                            return Err("psb: xchunk mismatch".into());
                        }
                        self.extra_chunk_offsets.clear();
                        self.extra_chunk_lengths.clear();
                    }
                }
            }
        }
        Ok(())
    }

    pub fn header(&self) -> &Header {
        &self.header
    }
    pub fn names(&self) -> &[String] {
        &self.names
    }
    pub fn strings(&self) -> &[String] {
        &self.strings
    }
    /// Raw container bytes currently held by the reader.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    /// Mutable byte view: same-size in-place edits keep every offset/table
    /// valid, so a patched file is a legal PSB without a full re-serializer.
    pub fn mutable_bytes(&mut self) -> &mut Vec<u8> {
        &mut self.data
    }
    /// Index of an existing pool string (exact match) or -1.
    pub fn string_index(&self, s: &str) -> i32 {
        for (i, item) in self.strings.iter().enumerate() {
            if item == s {
                return i as i32;
            }
        }
        -1
    }

    /// Absolute offset where the document root value lives.
    pub fn root_offset(&self) -> u32 {
        self.header.offset_entries
    }

    fn parse_array_head_impl(
        data: &[u8],
        off: u32,
    ) -> Option<(usize, usize, usize, usize)> {
        let off = off as usize;
        let len = data.len();
        if off >= len {
            return None;
        }
        let kind = data[off];
        if kind < Kind::ArrayN1.as_u8() || kind > Kind::ArrayN8.as_u8() {
            return None;
        }
        let cw = (kind - Kind::ArrayN1.as_u8()) as usize + 1;
        if off + 1 + cw + 1 > len {
            return None;
        }
        let cnt = rd_compact(&data[off + 1..], cw);
        if cnt > 0xFFFFFFF {
            return None;
        }
        let wm = data[off + 1 + cw];
        // entry-width marker byte: 0x0C..0x14, width = marker - 0x0C
        if wm < 0x0C || wm > Kind::ArrayN8.as_u8() {
            return None;
        }
        let ew = (wm - 0x0C) as usize;
        let ent = off + 1 + cw + 1;
        if ent as u64 + cnt * ew as u64 > len as u64 {
            return None;
        }
        // entry_width may be 0 (marker 0x0C); then the multiplication above
        // always holds, so an astronomically large cnt must still be rejected:
        // the entry count cannot exceed the bytes left after the header.
        if cnt > (len - ent) as u64 {
            return None;
        }
        Some((cw, cnt as usize, ew, ent))
    }

    fn parse_array_head(&self, off: u32) -> Option<(usize, usize, usize, usize)> {
        Self::parse_array_head_impl(&self.data, off)
    }

    /// Kind byte of the value at `off`.
    pub fn kind_at(&self, off: u32) -> Kind {
        match self.data.get(off as usize) {
            None => Kind::None,
            Some(&b) => Kind::from_u8(b),
        }
    }

    /// Raw kind byte of the value at `off` (`None` when out of bounds).
    pub fn raw_kind_at(&self, off: u32) -> Option<u8> {
        self.data.get(off as usize).copied()
    }

    /// Plain u32 arrays (ArrayN) -> values.
    pub fn array_values(&self, off: u32) -> Option<Vec<u32>> {
        let (_cw, cnt, ew, ent) = self.parse_array_head(off)?;
        let mut values = Vec::with_capacity(cnt);
        for i in 0..cnt {
            values.push(rd_compact(&self.data[ent + i * ew..], ew) as u32);
        }
        Some(values)
    }

    /// Objects (dictionary): returns keys + absolute child value offsets.
    pub fn object_entries(&self, off: u32) -> Option<(Vec<String>, Vec<u32>)> {
        let off_usize = off as usize;
        if off_usize >= self.data.len() || self.data[off_usize] != Kind::Objects.as_u8() {
            return None;
        }
        let mut keys: Vec<String> = Vec::new();
        let mut values: Vec<u32> = Vec::new();
        if self.header.version == 1 {
            // v1 objects: one array of offsets relative to the array end; each
            // entry is [u32 name index][value bytes...].
            let (_cw, cnt, ew, ent) = self.parse_array_head(off + 1)?;
            let base = (ent + cnt * ew) as u64;
            keys.reserve(cnt);
            values.reserve(cnt);
            for i in 0..cnt {
                let pos = base + rd_compact(&self.data[ent + i * ew..], ew);
                if pos + 4 > self.data.len() as u64 {
                    return None;
                }
                let idx = rd_u32(&self.data[pos as usize..pos as usize + 4]) as usize;
                if idx >= self.names.len() {
                    return None;
                }
                keys.push(self.names[idx].clone());
                values.push((pos + 4) as u32);
            }
            return Some((keys, values));
        }
        // [names array][offsets array]; child values are offsets relative to
        // the position right after the second array.
        let (_cw, cnt, ew, ent) = self.parse_array_head(off + 1)?;
        let mut ni: Vec<u32> = Vec::with_capacity(cnt);
        for i in 0..cnt {
            ni.push(rd_compact(&self.data[ent + i * ew..], ew) as u32);
        }
        let cursor = (ent + cnt * ew) as u32;
        let (_cw, cnt, ew, ent) = self.parse_array_head(cursor)?;
        let base = (ent + cnt * ew) as u32;
        keys.reserve(ni.len());
        values.reserve(ni.len());
        for idx in ni {
            if idx as usize >= self.names.len() {
                return None;
            }
            keys.push(self.names[idx as usize].clone());
        }
        for i in 0..cnt {
            let rel = rd_compact(&self.data[ent + i * ew..], ew) as u32;
            values.push(base.wrapping_add(rel));
        }
        Some((keys, values))
    }

    /// Looks up one object member in place (no temporaries).
    pub fn object_member(&self, off: u32, key: &str) -> Option<u32> {
        let off_usize = off as usize;
        if off_usize >= self.data.len() || self.data[off_usize] != Kind::Objects.as_u8() {
            return None;
        }
        if self.header.version == 1 {
            let (_cw, cnt, ew, ent) = self.parse_array_head(off + 1)?;
            let base = (ent + cnt * ew) as u64;
            for i in 0..cnt {
                let pos = base + rd_compact(&self.data[ent + i * ew..], ew);
                if pos + 4 > self.data.len() as u64 {
                    return None;
                }
                let idx = rd_u32(&self.data[pos as usize..pos as usize + 4]) as usize;
                if idx >= self.names.len() {
                    return None;
                }
                if self.names[idx] != key {
                    continue;
                }
                return Some((pos + 4) as u32);
            }
            return None;
        }
        let (_cw, names_cnt, names_ew, names_ent) = self.parse_array_head(off + 1)?;
        let cursor = (names_ent + names_cnt * names_ew) as u32;
        let (_cw, cnt, ew, ent) = self.parse_array_head(cursor)?;
        let base = ent + cnt * ew;
        let n = names_cnt.min(cnt);
        for i in 0..n {
            let idx =
                rd_compact(&self.data[names_ent + i * names_ew..], names_ew) as u64;
            if idx >= self.names.len() as u64 {
                return None;
            }
            if self.names[idx as usize] != key {
                continue;
            }
            let rel = rd_compact(&self.data[ent + i * ew..], ew) as u32;
            return Some((base as u32).wrapping_add(rel));
        }
        None
    }

    /// List: returns absolute child value offsets.
    pub fn list_items(&self, off: u32) -> Option<Vec<u32>> {
        let off_usize = off as usize;
        if off_usize >= self.data.len() || self.data[off_usize] != Kind::List.as_u8() {
            return None;
        }
        let (_cw, cnt, ew, ent) = self.parse_array_head(off + 1)?;
        let base = ent + cnt * ew;
        let mut values = Vec::with_capacity(cnt);
        for i in 0..cnt {
            let rel = rd_compact(&self.data[ent + i * ew..], ew) as u32;
            values.push((base as u32).wrapping_add(rel));
        }
        Some(values)
    }

    /// NumberN* -> integer (sign-extended from the encoded width).
    pub fn read_int(&self, off: u32) -> Option<i64> {
        let off = off as usize;
        if off >= self.data.len() {
            return None;
        }
        let kind = self.data[off];
        if kind == Kind::Null.as_u8() {
            return None;
        }
        if kind >= Kind::NumberN0.as_u8() && kind <= Kind::NumberN8.as_u8() {
            let w = (kind - Kind::NumberN0.as_u8()) as usize;
            if w == 0 {
                return Some(0);
            }
            if off + 1 + w > self.data.len() {
                return None;
            }
            let raw = rd_compact(&self.data[off + 1..], w);
            // sign-extend from the encoded width on a signed value
            let shift = 64 - 8 * w;
            let signed_raw = raw as i64;
            Some((signed_raw << shift) >> shift)
        } else {
            None
        }
    }

    /// NumberN* / Float / Double / Float0 -> double.
    pub fn read_double(&self, off: u32) -> Option<f64> {
        let off_usize = off as usize;
        if off_usize >= self.data.len() {
            return None;
        }
        let kind = self.data[off_usize];
        if kind == Kind::Null.as_u8() {
            return None;
        }
        if kind >= Kind::NumberN0.as_u8() && kind <= Kind::NumberN8.as_u8() {
            return self.read_int(off).map(|v| v as f64);
        }
        if kind == Kind::Float.as_u8() {
            if off_usize + 5 > self.data.len() {
                return None;
            }
            let bits = rd_u32(&self.data[off_usize + 1..off_usize + 5]);
            return Some(f32::from_bits(bits) as f64);
        }
        if kind == Kind::Double.as_u8() {
            if off_usize + 9 > self.data.len() {
                return None;
            }
            let bits = rd_compact(&self.data[off_usize + 1..off_usize + 9], 8);
            return Some(f64::from_bits(bits));
        }
        if kind == Kind::Float0.as_u8() {
            return Some(0.0);
        }
        None
    }

    /// StringN* -> string from the pool.
    pub fn read_string(&self, off: u32) -> Option<String> {
        let off = off as usize;
        if off >= self.data.len() {
            return None;
        }
        let kind = self.data[off];
        if kind < Kind::StringN1.as_u8() || kind > Kind::StringN4.as_u8() {
            return None;
        }
        let w = (kind - Kind::StringN1.as_u8()) as usize + 1;
        if off + 1 + w > self.data.len() {
            return None;
        }
        let idx = rd_compact(&self.data[off + 1..], w);
        if idx >= self.strings.len() as u64 {
            return None;
        }
        Some(self.strings[idx as usize].clone())
    }

    /// ResourceN* / ExtraChunkN* -> (chunk index, is_extra).
    pub fn read_resource(&self, off: u32) -> Option<(i32, bool)> {
        let off_usize = off as usize;
        if off_usize >= self.data.len() {
            return None;
        }
        let kind = self.data[off_usize];
        let mut x = false;
        let w: usize;
        if kind >= Kind::ResourceN1.as_u8() && kind <= Kind::ResourceN4.as_u8() {
            w = (kind - Kind::ResourceN1.as_u8()) as usize + 1;
        } else if kind >= Kind::ExtraChunkN1.as_u8() && kind <= Kind::ExtraChunkN4.as_u8() {
            x = true;
            w = (kind - Kind::ExtraChunkN1.as_u8()) as usize + 1;
        } else {
            return None;
        }
        if off_usize + 1 + w > self.data.len() {
            return None;
        }
        let index = rd_compact(&self.data[off_usize + 1..], w) as i32;
        Some((index, x))
    }

    /// Byte range of a resource resolved against the right chunk data base.
    pub fn chunk_bytes(&self, index: usize, extra: bool) -> Option<&[u8]> {
        let (offs, lens) = if extra {
            (&self.extra_chunk_offsets, &self.extra_chunk_lengths)
        } else {
            (&self.chunk_offsets, &self.chunk_lengths)
        };
        if index >= offs.len() || index >= lens.len() {
            return None;
        }
        let base: u32 = if extra {
            self.header.offset_extra_chunk_data.unwrap_or(0)
        } else {
            self.header.offset_chunk_data
        };
        let start = u64::from(base) + u64::from(offs[index]);
        let end = start + u64::from(lens[index]);
        if end > self.data.len() as u64 {
            return None;
        }
        Some(&self.data[start as usize..end as usize])
    }
}

// ---------------------------------------------------------------------------
// BC3/DXT5 software decoder (win-spec E-mote atlases are DXT5). Straight
// (non-premultiplied) RGBA out, 4 bytes per pixel.
// ---------------------------------------------------------------------------
fn decode_color_block(c: &[u8], out: &mut [[[u8; 4]; 4]; 4]) {
    let c0 = u16::from(c[0]) | (u16::from(c[1]) << 8);
    let c1 = u16::from(c[2]) | (u16::from(c[3]) << 8);
    let r0 = (((c0 >> 11) & 0x1F) as i32) << 3;
    let g0 = (((c0 >> 5) & 0x3F) as i32) << 2;
    let b0 = ((c0 & 0x1F) as i32) << 3;
    let r1 = (((c1 >> 11) & 0x1F) as i32) << 3;
    let g1 = (((c1 >> 5) & 0x3F) as i32) << 2;
    let b1 = ((c1 & 0x1F) as i32) << 3;
    let mut colors = [[0u8; 3]; 4];
    colors[0] = [r0 as u8, g0 as u8, b0 as u8];
    colors[1] = [r1 as u8, g1 as u8, b1 as u8];
    if c0 > c1 {
        colors[2] = [
            ((2 * r0 + r1) / 3) as u8,
            ((2 * g0 + g1) / 3) as u8,
            ((2 * b0 + b1) / 3) as u8,
        ];
        colors[3] = [
            ((r0 + 2 * r1) / 3) as u8,
            ((g0 + 2 * g1) / 3) as u8,
            ((b0 + 2 * b1) / 3) as u8,
        ];
    } else {
        colors[2] = [
            ((r0 + r1) / 2) as u8,
            ((g0 + g1) / 2) as u8,
            ((b0 + b1) / 2) as u8,
        ];
        colors[3] = [0, 0, 0];
    }
    let bits = rd_u32(&c[4..8]);
    for y in 0..4 {
        for x in 0..4 {
            let idx = ((bits >> (2 * (y * 4 + x))) & 3) as usize;
            out[y][x][0] = colors[idx][0];
            out[y][x][1] = colors[idx][1];
            out[y][x][2] = colors[idx][2];
            // opaque unless the 1-alpha (c0<=c1) transparent index was picked
            out[y][x][3] = if c0 <= c1 && idx == 3 { 0 } else { 255 };
        }
    }
}

/// BC3/DXT5 decode: 4x4 blocks, BC2-style 8-bit alpha interpolation + BC1
/// color block (DXT5 layout: 8 alpha bytes, then 8 color bytes per block).
/// Returns `None` on invalid dimensions or when `src` is too short.
pub fn decode_bc3(src: &[u8], width: i32, height: i32) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 || (width & 3) != 0 || (height & 3) != 0 {
        return None;
    }
    let width = width as usize;
    let height = height as usize;
    let bw = width / 4;
    let bh = height / 4;
    if src.len() < bw * bh * 16 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &src[(by * bw + bx) * 16..(by * bw + bx + 1) * 16];
            // alpha: 2 endpoint bytes + 6 bit-pair bytes (48 bits, 3b/texel)
            let a0 = blk[0];
            let a1 = blk[1];
            let mut alphas = [0u8; 8];
            alphas[0] = a0;
            alphas[1] = a1;
            if a0 > a1 {
                for i in 1..=6 {
                    alphas[i + 1] = (((6 - i) as u32 * a0 as u32 + i as u32 * a1 as u32) / 7) as u8;
                }
            } else {
                for i in 1..=4 {
                    alphas[i + 1] = (((4 - i) as u32 * a0 as u32 + i as u32 * a1 as u32) / 5) as u8;
                }
                alphas[6] = 0;
                alphas[7] = 255;
            }
            let mut alpha = [[0u8; 4]; 4];
            let mut abits: u64 = 0;
            for i in 0..6 {
                abits |= (blk[2 + i] as u64) << (8 * i);
            }
            for y in 0..4 {
                for x in 0..4 {
                    alpha[y][x] = alphas[((abits >> (3 * (y * 4 + x))) & 7) as usize];
                }
            }
            let mut color = [[[0u8; 4]; 4]; 4];
            decode_color_block(&blk[8..16], &mut color);
            for y in 0..4 {
                for x in 0..4 {
                    let px = bx * 4 + x;
                    let py = by * 4 + y;
                    let d = (py * width + px) * 4;
                    rgba[d] = color[y][x][0];
                    rgba[d + 1] = color[y][x][1];
                    rgba[d + 2] = color[y][x][2];
                    rgba[d + 3] = if color[y][x][3] != 0 { alpha[y][x] } else { 0 };
                }
            }
        }
    }
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cipher_keystream_deterministic() {
        let mut a = PsbCipher::new();
        a.init(0x02F0AF34);
        let mut b = PsbCipher::new();
        b.init(0x02F0AF34);
        let mut buf_a = [0u8; 16];
        let mut buf_b = [0u8; 16];
        a.xor_bytes(&mut buf_a);
        b.xor_bytes(&mut buf_b);
        assert_eq!(buf_a, buf_b);
        // undo restores
        let mut c = PsbCipher::new();
        c.init(0x02F0AF34);
        c.xor_bytes(&mut buf_a);
        assert_eq!(buf_a, [0u8; 16]);
    }

    #[test]
    fn load_rejects_bad_magic() {
        let mut r = PsbReader::new();
        let err = r.load(&[0u8; 64], true).unwrap_err();
        assert!(err.contains("magic"));
    }

    #[test]
    fn bc3_constant_block_decodes() {
        // 4x4 block: alpha endpoints 255/255, color c0=c1=white.
        let mut blk = [0u8; 16];
        blk[0] = 255;
        blk[1] = 255;
        blk[8] = 0xFF;
        blk[9] = 0xFF;
        blk[10] = 0xFF;
        blk[11] = 0xFF;
        let rgba = decode_bc3(&blk, 4, 4).unwrap();
        assert_eq!(rgba.len(), 64);
        // Reference decoder shifts RGB555/RGB565 up without bit replication,
        // so white (0xFFFF) expands to (248, 252, 248).
        for px in rgba.chunks_exact(4) {
            assert_eq!(px, &[248, 252, 248, 255]);
        }
    }
}
