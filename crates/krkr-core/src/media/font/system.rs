//! System font discovery: locates installed fonts by localized face name and
//! loads the matching face (including TTC collection indices) for ab_glyph.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct SystemFontEntry {
    pub path: PathBuf,
    pub index: u32,
    pub names: Vec<String>,
}

fn be16(b: &[u8], o: usize) -> u16 {
    if o + 2 <= b.len() {
        u16::from_be_bytes([b[o], b[o + 1]])
    } else {
        0
    }
}

fn be32(b: &[u8], o: usize) -> u32 {
    if o + 4 <= b.len() {
        u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0
    }
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn parse_name_table(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if data.len() < 6 {
        return out;
    }
    let count = be16(data, 2) as usize;
    let string_offset = be16(data, 4) as usize;
    for i in 0..count {
        let r = 6 + i * 12;
        if r + 12 > data.len() {
            break;
        }
        let platform = be16(data, r);
        let encoding = be16(data, r + 2);
        let name_id = be16(data, r + 6);
        if !matches!(name_id, 1 | 2 | 4 | 6 | 16 | 17) {
            continue;
        }
        let len = be16(data, r + 8) as usize;
        let ofs = be16(data, r + 10) as usize;
        let start = string_offset.saturating_add(ofs);
        let end = start.saturating_add(len);
        if start >= data.len() || end > data.len() {
            continue;
        }
        let raw = &data[start..end];
        let s = match platform {
            0 => decode_utf16be(raw),
            3 => {
                if encoding == 0 || encoding == 1 || encoding == 10 {
                    decode_utf16be(raw)
                } else {
                    continue;
                }
            }
            1 => decode_latin1(raw),
            _ => continue,
        };
        let s = s.trim().trim_matches('\0');
        if !s.is_empty() && !out.iter().any(|x: &String| x == s) {
            out.push(s.to_string());
        }
    }
    out
}

fn parse_font_file(path: &Path) -> Vec<SystemFontEntry> {
    let mut entries = Vec::new();
    let Ok(mut f) = File::open(path) else {
        return entries;
    };
    let mut head = [0u8; 12];
    if f.read_exact(&mut head).is_err() {
        return entries;
    }
    let mut offsets: Vec<u32> = Vec::new();
    if &head[0..4] == b"ttcf" {
        let num = be32(&head, 8).min(256);
        let mut buf = vec![0u8; num as usize * 4];
        if f.read_exact(&mut buf).is_err() {
            return entries;
        }
        for i in 0..num as usize {
            offsets.push(be32(&buf, i * 4));
        }
    } else {
        offsets.push(0);
    }
    for (idx, off) in offsets.iter().enumerate() {
        let mut hdr = [0u8; 12];
        if f.seek(SeekFrom::Start(*off as u64)).is_err() || f.read_exact(&mut hdr).is_err() {
            continue;
        }
        let num_tables = be16(&hdr, 4) as usize;
        if num_tables == 0 || num_tables > 512 {
            continue;
        }
        let mut recs = vec![0u8; num_tables * 16];
        if f.read_exact(&mut recs).is_err() {
            continue;
        }
        let mut name_off = None;
        let mut name_len = 0usize;
        for t in 0..num_tables {
            let r = t * 16;
            if &recs[r..r + 4] == b"name" {
                name_off = Some(be32(&recs, r + 8));
                name_len = be32(&recs, r + 12) as usize;
                break;
            }
        }
        let Some(noff) = name_off else {
            continue;
        };
        if name_len == 0 || name_len > (4 << 20) {
            continue;
        }
        let mut table = vec![0u8; name_len];
        if f.seek(SeekFrom::Start(noff as u64)).is_err() || f.read_exact(&mut table).is_err() {
            continue;
        }
        let names = parse_name_table(&table);
        if !names.is_empty() {
            entries.push(SystemFontEntry {
                path: path.to_path_buf(),
                index: idx as u32,
                names,
            });
        }
    }
    entries
}

fn collect_font_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 || out.len() > 20000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            collect_font_files(&p, depth + 1, out);
        } else if ft.is_file() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
                out.push(p);
            }
        }
    }
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let windir = std::env::var("WINDIR")
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        dirs.push(windir.join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".fonts"));
            dirs.push(h.join(".local/share/fonts"));
            dirs.push(h.join("Library/Fonts"));
        }
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
    }
    dirs
}

fn index() -> &'static Vec<SystemFontEntry> {
    static INDEX: OnceLock<Vec<SystemFontEntry>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut files = Vec::new();
        for d in system_font_dirs() {
            collect_font_files(&d, 0, &mut files);
        }
        files.sort();
        let mut entries = Vec::new();
        for p in files {
            entries.extend(parse_font_file(&p));
        }
        entries
    })
}

fn normalize_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Find an installed font whose (possibly localized) family/full name matches
/// `face`. Returns the file path, TTC index and all known names.
pub fn find_system_font(face: &str) -> Option<(PathBuf, u32, Vec<String>)> {
    let want = face.trim().trim_start_matches('@');
    if want.is_empty() {
        return None;
    }
    let want_norm = normalize_name(want);
    let entries = index();
    for e in entries {
        if e.names.iter().any(|n| n.eq_ignore_ascii_case(want)) {
            return Some((e.path.clone(), e.index, e.names.clone()));
        }
    }
    for e in entries {
        if e.names.iter().any(|n| normalize_name(n) == want_norm) {
            return Some((e.path.clone(), e.index, e.names.clone()));
        }
    }
    None
}
