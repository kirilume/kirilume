fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("read xp3");
    let archive = krkr_core::filesystem::archive::Xp3Archive::open(data).expect("open xp3");
    if args.len() > 2 {
        let bytes = archive.read(&args[2]).expect("read entry");
        if args.len() > 3 {
            let text = String::from_utf8_lossy(&bytes);
            let from: usize = args[3].parse().unwrap_or(1);
            let to: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
            for (i, line) in text.lines().enumerate() {
                let n = i + 1;
                if n >= from && n <= to {
                    println!("{:4}: {}", n, line);
                }
            }
        } else {
            print!("{}", String::from_utf8_lossy(&bytes));
        }
    } else {
        for e in archive.entries() {
            println!("{:8} {}", e.org_size, e.name);
        }
    }
}
