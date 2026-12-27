//! Embeds the application icon into the Windows executable.
//!
//! Builds a COFF `.res` resource file from `assets/icon.ico` in pure Rust
//! (no rc.exe / windres needed): one `RT_ICON` entry per icon image plus the
//! `RT_GROUP_ICON` entry that Explorer / the taskbar use for the exe icon.

use std::env;
use std::fs;
use std::path::PathBuf;

include!("../../scripts/ffmpeg_build.rs");

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

struct IcoImage {
    width: u8,
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

fn parse_ico(bytes: &[u8]) -> Option<Vec<IcoImage>> {
    if bytes.len() < 6 || le16(bytes, 0) != 0 || le16(bytes, 2) != 1 {
        return None;
    }
    let count = le16(bytes, 4) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > bytes.len() {
            return None;
        }
        let size = le32(bytes, off + 8) as usize;
        let img_off = le32(bytes, off + 12) as usize;
        if img_off.checked_add(size)? > bytes.len() {
            return None;
        }
        out.push(IcoImage {
            width: bytes[off],
            height: bytes[off + 1],
            color_count: bytes[off + 2],
            planes: le16(bytes, off + 4),
            bit_count: le16(bytes, off + 6),
            data: bytes[img_off..img_off + size].to_vec(),
        });
    }
    Some(out)
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn write_res_entry(buf: &mut Vec<u8>, type_id: u16, name_id: u16, memory_flags: u16, data: &[u8]) {
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&0x20u32.to_le_bytes()); // header size (ordinal type + name)
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&type_id.to_le_bytes());
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&name_id.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    buf.extend_from_slice(&memory_flags.to_le_bytes());
    buf.extend_from_slice(&0x0409u16.to_le_bytes()); // en-US
    buf.extend_from_slice(&0u32.to_le_bytes()); // Version
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(data);
    pad4(buf);
}

fn build_res(images: &[IcoImage]) -> Vec<u8> {
    // Leading empty resource header (DataSize 0, header size 0x20, type 0, name 0).
    let mut buf = Vec::with_capacity(32 + images.len() * 4096);
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0x20u32.to_le_bytes());
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&[0u8; 16]);

    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    for (i, img) in images.iter().enumerate() {
        write_res_entry(&mut buf, RT_ICON, (i + 1) as u16, 0x1010, &img.data);
    }
    // RT_GROUP_ICON (directory header + one GRPICONDIRENTRY per image).
    let mut grp = Vec::with_capacity(6 + images.len() * 14);
    grp.extend_from_slice(&0u16.to_le_bytes()); // reserved
    grp.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    grp.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (i, img) in images.iter().enumerate() {
        grp.push(img.width);
        grp.push(img.height);
        grp.push(img.color_count);
        grp.push(0);
        grp.extend_from_slice(&img.planes.to_le_bytes());
        grp.extend_from_slice(&img.bit_count.to_le_bytes());
        grp.extend_from_slice(&(img.data.len() as u32).to_le_bytes());
        grp.extend_from_slice(&((i + 1) as u16).to_le_bytes());
    }
    write_res_entry(&mut buf, RT_GROUP_ICON, 1, 0x1030, &grp);
    buf
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    copy_ffmpeg_to_target();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let bytes = fs::read(manifest.join("assets/icon.ico")).expect("read assets/icon.ico");
    let images = parse_ico(&bytes).expect("parse assets/icon.ico");
    assert!(!images.is_empty(), "assets/icon.ico has no images");
    let res = build_res(&images);
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("kirilume-icon.res");
    fs::write(&out, res).expect("write icon resource");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
