//! Kirikiroid2 archive formats (`ZIPArchive.cpp`, `TARArchive.cpp`):
//! read-only backends registered with the engine storage.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Mutex;

use krkr_core::filesystem::archive::{ArchiveBackend, ArchiveFormat};
use krkr_core::filesystem::xp3filter::normalize_in_archive_name;

fn norm_key(name: &str) -> String {
    normalize_in_archive_name(name).to_lowercase()
}

// ---------------------------------------------------------------------------
// ZIP
// ---------------------------------------------------------------------------

struct ZipBackend {
    archive: Mutex<zip::ZipArchive<Cursor<Vec<u8>>>>,
    entries: HashMap<String, (String, usize)>,
}

pub struct ZipFormat;

impl ArchiveFormat for ZipFormat {
    fn name(&self) -> &'static str {
        "zip"
    }

    fn open(&self, data: &[u8]) -> Option<Box<dyn ArchiveBackend>> {
        if data.len() < 4 || data[0] != b'P' || data[1] != b'K' {
            return None;
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(data.to_vec())).ok()?;
        let mut entries = HashMap::new();
        for i in 0..archive.len() {
            let Ok(entry) = archive.by_index(i) else {
                continue;
            };
            let name = entry.name().to_string();
            entries
                .entry(norm_key(&name))
                .or_insert((name, i));
        }
        Some(Box::new(ZipBackend {
            archive: Mutex::new(archive),
            entries,
        }))
    }
}

impl ArchiveBackend for ZipBackend {
    fn find(&self, name: &str) -> Option<String> {
        self.entries
            .get(&norm_key(name))
            .map(|(orig, _)| orig.clone())
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, idx) = self.entries.get(&norm_key(name))?;
        let mut archive = match self.archive.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut file = archive.by_index(*idx).ok()?;
        let mut out = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut out).ok()?;
        Some(out)
    }
}

// ---------------------------------------------------------------------------
// TAR
// ---------------------------------------------------------------------------

struct TarBackend {
    data: Vec<u8>,
    entries: HashMap<String, (String, usize, usize)>,
}

fn tar_header_valid(h: &[u8]) -> bool {
    if h.len() < 512 {
        return false;
    }
    let mut sum_unsigned: u32 = 0;
    let mut sum_signed: i32 = 0;
    for (i, &b) in h.iter().take(512).enumerate() {
        let v = if (148..156).contains(&i) { b' ' } else { b };
        sum_unsigned += v as u32;
        sum_signed += (v as i8) as i32;
    }
    let mut chk: u32 = 0;
    for &c in &h[148..156] {
        if c.is_ascii_digit() {
            chk = chk.wrapping_mul(8).wrapping_add((c - b'0') as u32);
        }
    }
    chk == sum_unsigned || chk == sum_signed as u32
}

pub struct TarFormat;

impl ArchiveFormat for TarFormat {
    fn name(&self) -> &'static str {
        "tar"
    }

    fn open(&self, data: &[u8]) -> Option<Box<dyn ArchiveBackend>> {
        if data.len() < 512 {
            return None;
        }
        if !tar_header_valid(&data[..512]) {
            return None;
        }
        // Basic header validity check like the original plugin (checksum).
        let mut entries = HashMap::new();
        {
            let mut archive = tar::Archive::new(Cursor::new(data));
            let iter = archive.entries().ok()?;
            for ent in iter {
                let Ok(entry) = ent else {
                    continue;
                };
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let offset = entry.raw_file_position() as usize;
                let size = entry.size() as usize;
                if offset.checked_add(size)? > data.len() {
                    continue;
                }
                let Ok(path) = entry.path() else {
                    continue;
                };
                let name = path.to_string_lossy().replace('\\', "/");
                entries
                    .entry(norm_key(&name))
                    .or_insert((name, offset, size));
            }
        }
        Some(Box::new(TarBackend {
            data: data.to_vec(),
            entries,
        }))
    }
}

impl ArchiveBackend for TarBackend {
    fn find(&self, name: &str) -> Option<String> {
        self.entries.get(&norm_key(name)).map(|(n, _, _)| n.clone())
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, off, size) = self.entries.get(&norm_key(name))?;
        let end = off.checked_add(*size)?;
        if end > self.data.len() {
            return None;
        }
        Some(self.data[*off..end].to_vec())
    }
}
