use krkr_core::filesystem::archive::Xp3Archive;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let filter = std::env::args().nth(2).unwrap_or_default();
    let a = Xp3Archive::open_file(std::path::Path::new(&path)).unwrap();
    if filter.is_empty() {
        let mut count = 0;
        let mut tjs = 0;
        let mut tjsbc = 0;
        for e in a.entries() {
            let n = e.name.to_ascii_lowercase();
            if n.ends_with(".tjs") {
                tjs += 1;
                if let Ok(d) = a.read_entry(e) {
                    if d.starts_with(b"TJS2") {
                        tjsbc += 1;
                    }
                }
            }
            if n.ends_with(".ks") || n.ends_with(".tjs") || n.ends_with(".dll") {
                count += 1;
            }
            if n.contains("startup") || n.contains("patch") || n.ends_with(".dll") {
                println!("{:9} {}", e.org_size, e.name);
            }
        }
        eprintln!("total matched {} tjs {} tjsbytecode {}", count, tjs, tjsbc);
    } else {
        for e in a.entries() {
            if e.name.to_ascii_lowercase().contains(&filter.to_ascii_lowercase()) {
                println!("{:9} {}", e.org_size, e.name);
            }
        }
    }
    let out = std::env::args().nth(3);
    if let Some(out) = out {
        for e in a.entries() {
            let n = e.name.to_ascii_lowercase();
            if n.ends_with(".tjs") || n.ends_with(".ks") || n.ends_with(".dll") {
                let rel = e.name.replace('\\', "/");
                let p = format!("{}/{}", out, rel);
                std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
                std::fs::write(p, a.read_entry(e).unwrap()).unwrap();
            }
        }
    }
}
