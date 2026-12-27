//! Generic XP3 extraction/content filter hook used by `StorageManager`.
//!
//! The implementation (`plugins/xp3filter.cpp` semantics) lives in the
//! `krkr-plugin` crate's `xp3filter` module; the core only defines the hook
//! interface and the shared in-archive name normalization.

use tjs2::Value;

/// One extraction-filter call (`tTVPXP3ExtractionFilterInfo`).
pub struct Xp3ExtractionFilterInfo<'a> {
    /// Offset of this chunk in the uncompressed stream.
    pub offset: u64,
    /// Chunk bytes, transformed in place by the filter.
    pub buffer: &'a mut Vec<u8>,
    /// File hash from the XP3 `adlr` chunk.
    pub file_hash: u32,
    /// Normalized in-archive storage name.
    pub file_name: &'a str,
}

/// `tTVPArchive::NormalizeInArchiveStorageName`: ASCII lower-case,
/// backslashes to slashes, collapse duplicated slashes.
pub fn normalize_in_archive_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let c = if ch.is_ascii_uppercase() {
            ch.to_ascii_lowercase()
        } else if ch == '\\' {
            '/'
        } else {
            ch
        };
        if c == '/' && (out.is_empty() || out.ends_with('/')) {
            continue;
        }
        out.push(c);
    }
    out
}

/// Archive extraction/content filter registered by the `xp3filter` plugin.
pub trait Xp3FilterHook {
    fn extract(
        &mut self,
        info: &mut Xp3ExtractionFilterInfo<'_>,
        ctx: &mut Value,
    ) -> Result<(), String>;
    fn content(
        &mut self,
        filepath: &str,
        archivename: &str,
        filesize: u64,
        ctx: &mut Value,
    ) -> Result<i64, String>;
}
