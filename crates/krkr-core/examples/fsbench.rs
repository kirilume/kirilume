//! Read-path benchmark for the storage layer over a real XP3 archive.
//!
//! Usage: cargo run --release -p krkr-core --example fsbench -- <archive.xp3> [cache_mb]
//!
//! Compares the uncached `FileReadAt` source against a block-cached
//! `CachedReadAt` for (a) a full pass over every entry and (b) a repeated
//! "hot set" pass over script/config-sized entries (the access pattern KAG
//! games exercise on scenario reload / storage probes).

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use krkr_core::filesystem::archive::Xp3Archive;
use krkr_core::filesystem::vfs::{CachedReadAt, FileReadAt, ReadAt};

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1048576.0
}

fn rate(bytes: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        0.0
    } else {
        mib(bytes) / secs
    }
}

fn read_all(archive: &Xp3Archive) -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    for e in archive.entries() {
        if let Ok(d) = archive.read_entry(e) {
            total += d.len() as u64;
            count += 1;
        }
    }
    (total, count)
}

fn read_hot_set(archive: &Xp3Archive, iters: usize) -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    for _ in 0..iters {
        for e in archive.entries() {
            let n = e.name.to_ascii_lowercase();
            let hot = n.ends_with(".tjs")
                || n.ends_with(".ks")
                || n.ends_with(".csv")
                || n.ends_with(".ini")
                || n.ends_with(".txt")
                || n.ends_with(".asd");
            if hot {
                if let Ok(d) = archive.read_entry(e) {
                    total += d.len() as u64;
                    count += 1;
                }
            }
        }
    }
    (total, count)
}

fn bench_vfs_write_read() {
    use krkr_core::filesystem::vfs::{MemoryVfs, NativeVfs, Vfs};
    const SIZE: usize = 64 * 1024 * 1024;
    let blob = vec![0xA5u8; SIZE];

    let dir = std::env::temp_dir().join(format!("krkr-fsbench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bench.bin");
    let native = NativeVfs::with_cache_bytes(0);
    let t = Instant::now();
    native.write(&path, &blob).unwrap();
    let w_secs = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let back = native.read(&path).unwrap();
    let r_secs = t.elapsed().as_secs_f64();
    assert_eq!(back.len(), SIZE);
    let _ = native.remove_dir_all(&dir);
    println!(
        "vfs write  native : {:6.1} MiB in {:6.3} s = {:6.0} MiB/s",
        mib(SIZE as u64),
        w_secs,
        rate(SIZE as u64, w_secs)
    );
    println!(
        "vfs read   native : {:6.1} MiB in {:6.3} s = {:6.0} MiB/s",
        mib(SIZE as u64),
        r_secs,
        rate(SIZE as u64, r_secs)
    );

    let mem = MemoryVfs::new();
    let mpath = Path::new("/mem/bench.bin");
    let t = Instant::now();
    mem.write(mpath, &blob).unwrap();
    let mw = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let read_back = mem.read(mpath).unwrap();
    let mrv = t.elapsed().as_secs_f64();
    assert_eq!(read_back.len(), SIZE);
    println!(
        "vfs write  memory : {:6.1} MiB in {:6.3} s = {:6.0} MiB/s",
        mib(SIZE as u64),
        mw,
        rate(SIZE as u64, mw)
    );
    println!(
        "vfs read   memory : {:6.1} MiB in {:6.3} s = {:6.0} MiB/s",
        mib(SIZE as u64),
        mrv,
        rate(SIZE as u64, mrv)
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: fsbench <archive.xp3> [cache_mb] [hot_iters]");
        std::process::exit(2);
    };
    let cache_mb: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(16);
    let hot_iters: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);

    // --- Uncached direct file reads -----------------------------------
    let t = Instant::now();
    let direct_src: Arc<dyn ReadAt> =
        Arc::new(FileReadAt::open(Path::new(path)).expect("open archive"));
    let direct = Xp3Archive::open_source(direct_src.clone()).expect("parse xp3");
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let entries = direct.entries().len();

    let t = Instant::now();
    let (dir_bytes, dir_count) = read_all(&direct);
    let dir_secs = t.elapsed().as_secs_f64();

    let t = Instant::now();
    let (dir_hot_bytes, _) = read_hot_set(&direct, hot_iters);
    let dir_hot_secs = t.elapsed().as_secs_f64();

    // --- Cached source (block LRU) ------------------------------------
    let t = Instant::now();
    let cached_src: Arc<dyn ReadAt> = Arc::new(CachedReadAt::new(
        direct_src.clone(),
        cache_mb.saturating_mul(1024 * 1024),
    ));
    let cached = Xp3Archive::open_source(cached_src.clone()).expect("parse xp3 (cached)");
    let open_cached_ms = t.elapsed().as_secs_f64() * 1000.0;

    let t = Instant::now();
    let (cold_bytes, _) = read_all(&cached);
    let cold_secs = t.elapsed().as_secs_f64();

    let t = Instant::now();
    let (warm_bytes, _) = read_all(&cached);
    let warm_secs = t.elapsed().as_secs_f64();

    let t = Instant::now();
    let (hot_bytes, _) = read_hot_set(&cached, hot_iters);
    let hot_secs = t.elapsed().as_secs_f64();

    println!("archive: {path}");
    println!(
        "entries: {entries}  cache: {cache_mb} MiB  hot-set iters: {hot_iters}  open(index parse): direct {open_ms:.1} ms / cached {open_cached_ms:.1} ms"
    );
    println!(
        "full pass  direct    : {:7.1} MiB in {:6.2} s = {:6.0} MiB/s ({} entries)",
        mib(dir_bytes),
        dir_secs,
        rate(dir_bytes, dir_secs),
        dir_count
    );
    println!(
        "full pass  cached cold: {:7.1} MiB in {:6.2} s = {:6.0} MiB/s",
        mib(cold_bytes),
        cold_secs,
        rate(cold_bytes, cold_secs)
    );
    println!(
        "full pass  cached warm: {:7.1} MiB in {:6.2} s = {:6.0} MiB/s",
        mib(warm_bytes),
        warm_secs,
        rate(warm_bytes, warm_secs)
    );
    println!(
        "hot x{hot_iters:<2} direct     : {:7.1} MiB in {:6.2} s = {:6.0} MiB/s",
        mib(dir_hot_bytes),
        dir_hot_secs,
        rate(dir_hot_bytes, dir_hot_secs)
    );
    println!(
        "hot x{hot_iters:<2} cached     : {:7.1} MiB in {:6.2} s = {:6.0} MiB/s  (speedup {:.1}x)",
        mib(hot_bytes),
        hot_secs,
        rate(hot_bytes, hot_secs),
        if hot_secs > 0.0 {
            dir_hot_secs / hot_secs
        } else {
            0.0
        }
    );
    bench_vfs_write_read();
}
