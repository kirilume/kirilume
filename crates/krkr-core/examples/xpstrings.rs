use krkr_core::filesystem::archive::Xp3Archive;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let needle = std::env::args().nth(2).unwrap();
    let data = std::fs::read(&path).unwrap();
    let a = Xp3Archive::open(data).unwrap();
    for e in a.entries() {
        if !e.name.to_ascii_lowercase().ends_with(".tjs") { continue; }
        let Ok(d) = a.read_entry(e) else { continue };
        if !d.starts_with(b"TJS2") { continue; }
        // crude UTF-16LE string scan of DATA area (strings pool): decode printable runs
        let units: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let mut cur = String::new();
        for u in units {
            if (0x20..0x7f).contains(&u) || u >= 0x80 {
                if let Some(c) = char::from_u32(u as u32) { cur.push(c); continue; }
            }
            if !cur.is_empty() {
                if cur.contains(&needle) { println!("{}: {}", e.name, cur); }
                cur.clear();
            }
        }
    }
}
