//! Storage-layer virtual filesystem for Kirilume (zero external dependencies).
//!
//! - [`ReadAt`]: random-access byte sources (XP3 archives): [`FileReadAt`],
//!   [`MemoryReadAt`] and the block-aligned LRU [`CachedReadAt`].
//! - [`Vfs`]: host filesystem operations: [`NativeVfs`] (std::fs),
//!   [`MemoryVfs`] and the whole-file LRU [`CachedVfs`] wrapper.
//! - `opfs` (wasm32 only): OPFS backend driven through a JS worker bridge.

#[cfg(target_arch = "wasm32")]
pub mod opfs;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Random-access byte source (XP3 archives are parsed and read through this).
pub trait ReadAt: Send + Sync {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String>;
}

/// `std::fs::File` random-access source.
pub struct FileReadAt {
    file: Mutex<File>,
    len: u64,
}

impl FileReadAt {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file: Mutex::new(file),
            len,
        })
    }
}

impl ReadAt for FileReadAt {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let end = offset
            .checked_add(size as u64)
            .ok_or_else(|| "XP3 read size overflow".to_string())?;
        if end > self.len {
            return Err("XP3 read out of range".to_string());
        }
        let mut f = self
            .file
            .lock()
            .map_err(|_| "XP3 file lock poisoned".to_string())?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("XP3 seek failed: {}", e))?;
        let mut buf = Vec::with_capacity(size);
        f.by_ref()
            .take(size as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("XP3 read failed: {}", e))?;
        if buf.len() != size {
            return Err("XP3 read failed: unexpected end of file".to_string());
        }
        Ok(buf)
    }
}

/// In-memory random-access source.
pub struct MemoryReadAt {
    data: Vec<u8>,
}

impl MemoryReadAt {
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }
}

impl ReadAt for MemoryReadAt {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let end = offset
            .checked_add(size as u64)
            .ok_or_else(|| "XP3 read size overflow".to_string())?;
        if end > self.data.len() as u64 {
            return Err("XP3 read out of range".to_string());
        }
        Ok(self.data[offset as usize..end as usize].to_vec())
    }
}

/// Default block granularity of [`CachedReadAt`].
pub const DEFAULT_BLOCK_BYTES: usize = 64 * 1024;
/// Default cache capacity per mounted archive (override: `KRKR_FS_CACHE_MB`).
pub const DEFAULT_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Block-aligned LRU read cache in front of another [`ReadAt`] source.
///
/// Reads larger than a quarter of the cache bypass it: big one-shot assets
/// (video, large CG) would only thrash the LRU.
pub struct CachedReadAt {
    inner: Arc<dyn ReadAt>,
    block_size: usize,
    max_bytes: usize,
    state: Mutex<CacheState>,
    hits: AtomicU64,
    misses: AtomicU64,
}

struct CacheState {
    map: HashMap<u64, Arc<Vec<u8>>>,
    order: VecDeque<u64>,
    bytes: usize,
}

impl CachedReadAt {
    pub fn new(inner: Arc<dyn ReadAt>, max_bytes: usize) -> Self {
        Self::with_block_size(inner, max_bytes, DEFAULT_BLOCK_BYTES)
    }

    pub fn with_block_size(inner: Arc<dyn ReadAt>, max_bytes: usize, block_size: usize) -> Self {
        let block_size = block_size.max(1).min(max_bytes.max(1));
        Self {
            inner,
            block_size,
            max_bytes,
            state: Mutex::new(CacheState {
                map: HashMap::new(),
                order: VecDeque::new(),
                bytes: 0,
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// (hit count, miss count) since creation.
    pub fn stats(&self) -> (u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }

    fn touch(state: &mut CacheState, idx: u64) {
        if let Some(pos) = state.order.iter().position(|&b| b == idx) {
            state.order.remove(pos);
        }
        state.order.push_back(idx);
    }

    fn block_for(&self, idx: u64) -> Result<Arc<Vec<u8>>, String> {
        let cached = match self.state.lock() {
            Ok(state) => state.map.get(&idx).cloned(),
            Err(_) => None,
        };
        if let Some(block) = cached {
            if let Ok(mut state) = self.state.lock() {
                Self::touch(&mut state, idx);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(block);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let start = idx
            .checked_mul(self.block_size as u64)
            .ok_or_else(|| "XP3 read size overflow".to_string())?;
        let total = self.inner.len();
        let len = (self.block_size as u64).min(total.saturating_sub(start)) as usize;
        let data = Arc::new(self.inner.read_range(start, len)?);
        if let Ok(mut state) = self.state.lock() {
            if !state.map.contains_key(&idx) {
                while state.bytes + data.len() > self.max_bytes {
                    let Some(evict) = state.order.pop_front() else {
                        break;
                    };
                    if let Some(old) = state.map.remove(&evict) {
                        state.bytes -= old.len();
                    }
                }
                state.bytes += data.len();
                state.order.push_back(idx);
                state.map.insert(idx, data.clone());
            }
        }
        Ok(data)
    }
}

impl ReadAt for CachedReadAt {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let end = offset
            .checked_add(size as u64)
            .ok_or_else(|| "XP3 read size overflow".to_string())?;
        if end > self.inner.len() {
            return Err("XP3 read out of range".to_string());
        }
        if self.max_bytes == 0 || size > self.max_bytes / 4 {
            return self.inner.read_range(offset, size);
        }
        let bs = self.block_size as u64;
        let mut out = Vec::with_capacity(size);
        let mut pos = offset;
        while pos < end {
            let idx = pos / bs;
            let block = self.block_for(idx)?;
            let in_off = (pos - idx * bs) as usize;
            let take = (end - pos).min((block.len() - in_off) as u64) as usize;
            out.extend_from_slice(&block[in_off..in_off + take]);
            pos += take as u64;
        }
        Ok(out)
    }
}

/// Host filesystem operations used by the storage layer.
pub trait Vfs: Send + Sync {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    fn is_file(&self, path: &Path) -> bool;
    fn is_dir(&self, path: &Path) -> bool;
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    /// Opens a random-access read source; native impls wrap it in the block
    /// cache when caching is enabled.
    fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>>;
    /// Names of the files directly inside `path` (non-recursive). Optional:
    /// backends that cannot enumerate directories return an error.
    fn list_dir(&self, _path: &Path) -> io::Result<Vec<String>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "vfs: list_dir unsupported",
        ))
    }
}

/// Cache budget per archive from `KRKR_FS_CACHE_MB` (0 disables caching).
pub fn cache_bytes_from_env() -> usize {
    match std::env::var("KRKR_FS_CACHE_MB") {
        Ok(v) => v
            .trim()
            .parse::<usize>()
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or(DEFAULT_CACHE_BYTES),
        Err(_) => DEFAULT_CACHE_BYTES,
    }
}

/// Native (`std::fs`) VFS used on desktop and Android.
pub struct NativeVfs {
    cache_bytes: usize,
}

impl NativeVfs {
    pub fn new() -> Self {
        Self::with_cache_bytes(cache_bytes_from_env())
    }

    pub fn with_cache_bytes(cache_bytes: usize) -> Self {
        Self { cache_bytes }
    }
}

impl Default for NativeVfs {
    fn default() -> Self {
        Self::new()
    }
}

impl Vfs for NativeVfs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }
    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        std::fs::write(path, data)
    }
    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        std::fs::copy(from, to)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>> {
        let file = Arc::new(FileReadAt::open(path)?);
        if self.cache_bytes > 0 {
            Ok(Arc::new(CachedReadAt::new(file, self.cache_bytes)))
        } else {
            Ok(file)
        }
    }
    fn list_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                out.push(name.to_string());
            }
        }
        out.sort();
        Ok(out)
    }
}

pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Default capacity of [`CachedVfs`] (whole small loose files / savedata).
pub const DEFAULT_FILE_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// File-cache budget from `KRKR_FS_FILE_CACHE_MB` (0 disables caching).
pub fn file_cache_bytes_from_env() -> usize {
    match std::env::var("KRKR_FS_FILE_CACHE_MB") {
        Ok(v) => v
            .trim()
            .parse::<usize>()
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or(DEFAULT_FILE_CACHE_BYTES),
        Err(_) => DEFAULT_FILE_CACHE_BYTES,
    }
}

/// Whole-file LRU cache in front of any [`Vfs`].
///
/// Loose game files, KAG save data (`savedata/*.ksd`) and config files are
/// re-read constantly (save menus, scenario reloads, storage probes); caching
/// them turns repeat reads into memory copies. Mutations made through this
/// wrapper (`write` / `copy` / `remove_file` / `remove_dir_all`) invalidate
/// the affected entries, so savedata reads are always coherent with writes.
pub struct CachedVfs {
    inner: Arc<dyn Vfs>,
    max_bytes: usize,
    max_file_bytes: usize,
    state: Mutex<FileCacheState>,
    hits: AtomicU64,
    misses: AtomicU64,
}

struct FileCacheState {
    map: HashMap<PathBuf, Vec<u8>>,
    order: VecDeque<PathBuf>,
    bytes: usize,
}

impl CachedVfs {
    pub fn new(inner: Arc<dyn Vfs>, max_bytes: usize) -> Self {
        // Cache entries up to half the budget (at least one entry fits twice).
        let max_file_bytes = if max_bytes >= 128 * 1024 {
            max_bytes / 2
        } else {
            max_bytes
        };
        Self::with_limits(inner, max_bytes, max_file_bytes)
    }

    pub fn with_limits(inner: Arc<dyn Vfs>, max_bytes: usize, max_file_bytes: usize) -> Self {
        Self {
            inner,
            max_bytes,
            max_file_bytes: max_file_bytes.min(max_bytes.max(1)),
            state: Mutex::new(FileCacheState {
                map: HashMap::new(),
                order: VecDeque::new(),
                bytes: 0,
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// (hit count, miss count) since creation.
    pub fn stats(&self) -> (u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }

    fn invalidate_key(state: &mut FileCacheState, key: &Path) {
        if let Some(old) = state.map.remove(key) {
            state.bytes -= old.len();
            if let Some(pos) = state.order.iter().position(|k| k == key) {
                state.order.remove(pos);
            }
        }
    }

    fn touch(state: &mut FileCacheState, key: &Path) {
        if let Some(pos) = state.order.iter().position(|k| k == key) {
            state.order.remove(pos);
        }
        state.order.push_back(key.to_path_buf());
    }

    fn insert(&self, key: PathBuf, data: Vec<u8>) {
        if data.len() > self.max_file_bytes {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            if state.map.contains_key(&key) {
                return;
            }
            while state.bytes + data.len() > self.max_bytes {
                let Some(evict) = state.order.pop_front() else {
                    break;
                };
                if let Some(old) = state.map.remove(&evict) {
                    state.bytes -= old.len();
                }
            }
            state.bytes += data.len();
            state.order.push_back(key.clone());
            state.map.insert(key, data);
        }
    }

    fn invalidate(&self, path: &Path) {
        if let Ok(mut state) = self.state.lock() {
            Self::invalidate_key(&mut state, &normalize_path(path));
        }
    }
}

impl Vfs for CachedVfs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }
    fn is_file(&self, path: &Path) -> bool {
        self.inner.is_file(path)
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if self.max_bytes == 0 {
            return self.inner.read(path);
        }
        let key = normalize_path(path);
        let cached = match self.state.lock() {
            Ok(state) => state.map.get(&key).cloned(),
            Err(_) => None,
        };
        if let Some(data) = cached {
            if let Ok(mut state) = self.state.lock() {
                Self::touch(&mut state, &key);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(data);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let data = self.inner.read(path)?;
        self.insert(key, data.clone());
        Ok(data)
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let result = self.inner.write(path, data);
        self.invalidate(path);
        result
    }
    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        let result = self.inner.copy(from, to);
        if result.is_ok() {
            self.invalidate(to);
        }
        result
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let result = self.inner.remove_file(path);
        self.invalidate(path);
        result
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let result = self.inner.remove_dir_all(path);
        if let Ok(mut state) = self.state.lock() {
            let key = normalize_path(path);
            let affected: Vec<PathBuf> = state
                .map
                .keys()
                .filter(|k| k.starts_with(&key))
                .cloned()
                .collect();
            for k in affected {
                Self::invalidate_key(&mut state, &k);
            }
        }
        result
    }
    fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>> {
        self.inner.open_read(path)
    }
    fn list_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        self.inner.list_dir(path)
    }
}

/// In-memory VFS: directories are implicit, files live in a map. Used by
/// tests and as the reference shape for a future web backend.
#[derive(Default)]
pub struct MemoryVfs {
    files: Mutex<HashMap<PathBuf, Vec<u8>>>,
}

impl MemoryVfs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, path: &Path, data: Vec<u8>) {
        self.files
            .lock()
            .unwrap()
            .insert(normalize_path(path), data);
    }
}

impl Vfs for MemoryVfs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(normalize_path(path))
    }
    fn is_file(&self, path: &Path) -> bool {
        self.files.lock().unwrap().contains_key(&normalize_path(path))
    }
    fn is_dir(&self, _path: &Path) -> bool {
        true
    }
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.files
            .lock()
            .unwrap()
            .get(&normalize_path(path))
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "memory vfs: file not found"))
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.insert(path, data.to_vec());
        Ok(())
    }
    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        let data = self.read(from)?;
        let len = data.len() as u64;
        self.write(to, &data)?;
        Ok(len)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.files
            .lock()
            .unwrap()
            .remove(&normalize_path(path))
            .map(|_| ())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "memory vfs: file not found"))
    }
    fn create_dir_all(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let key = normalize_path(path);
        self.files.lock().unwrap().retain(|p, _| !p.starts_with(&key));
        Ok(())
    }
    fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>> {
        let data = self.read(path)?;
        Ok(Arc::new(MemoryReadAt::new(data)))
    }
    fn list_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        let dir = normalize_path(path);
        let mut out = Vec::new();
        if let Ok(files) = self.files.lock() {
            for p in files.keys() {
                if p.parent() == Some(dir.as_path()) {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        out.push(name.to_string());
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test source that records how many bytes it served.
    struct CountingSource {
        data: Vec<u8>,
        bytes_served: Mutex<u64>,
        calls: Mutex<u64>,
    }

    impl CountingSource {
        fn new(data: Vec<u8>) -> Arc<Self> {
            Arc::new(Self {
                data,
                bytes_served: Mutex::new(0),
                calls: Mutex::new(0),
            })
        }
        fn served(&self) -> (u64, u64) {
            (
                *self.bytes_served.lock().unwrap(),
                *self.calls.lock().unwrap(),
            )
        }
    }

    impl ReadAt for CountingSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }
        fn read_range(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
            *self.calls.lock().unwrap() += 1;
            *self.bytes_served.lock().unwrap() += size as u64;
            MemoryReadAt::new(self.data.clone()).read_range(offset, size)
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn cached_read_at_reuses_blocks_and_slices_ranges() {
        let src = CountingSource::new(pattern(100));
        // Cache of 256 bytes (bypass threshold 64) so all reads below use it.
        let cached = CachedReadAt::with_block_size(src.clone(), 256, 16);
        // Two overlapping reads inside the first block: one fetch, one hit.
        assert_eq!(cached.read_range(0, 10).unwrap(), pattern(100)[0..10]);
        assert_eq!(cached.read_range(5, 8).unwrap(), pattern(100)[5..13]);
        let (served, calls) = src.served();
        assert_eq!(calls, 1);
        assert_eq!(served, 16);
        // Range spanning three blocks fetches only the missing two.
        let got = cached.read_range(10, 25).unwrap();
        assert_eq!(got, pattern(100)[10..35]);
        let (_, calls) = src.served();
        assert_eq!(calls, 3);
        let (hits, misses) = cached.stats();
        assert!(hits >= 2 && misses == 3, "hits={hits} misses={misses}");
        // Tail read shorter than a full block.
        assert_eq!(cached.read_range(90, 10).unwrap(), pattern(100)[90..100]);
    }

    #[test]
    fn cached_read_at_evicts_lru_and_bypasses_large_reads() {
        let src = CountingSource::new(pattern(256));
        // Cache holds two 16-byte blocks.
        let cached = CachedReadAt::with_block_size(src.clone(), 32, 16);
        cached.read_range(0, 4).unwrap(); // block 0
        cached.read_range(16, 4).unwrap(); // block 1
        cached.read_range(0, 4).unwrap(); // hit block 0 -> MRU
        cached.read_range(32, 4).unwrap(); // block 2 evicts block 1 (LRU)
        let (_, calls) = src.served();
        assert_eq!(calls, 3);
        cached.read_range(16, 4).unwrap(); // block 1 was evicted -> refetch
        let (_, calls) = src.served();
        assert_eq!(calls, 4);
        // Reads larger than a quarter of the cache bypass it.
        let big = cached.read_range(64, 40).unwrap();
        assert_eq!(big, pattern(256)[64..104]);
        let (_, calls) = src.served();
        assert_eq!(calls, 5);
    }

    #[test]
    fn cached_read_at_bounds_check() {
        let src = CountingSource::new(pattern(32));
        let cached = CachedReadAt::with_block_size(src, 64, 16);
        assert!(cached.read_range(30, 4).is_err());
        assert!(cached.read_range(0, 0).unwrap().is_empty());
    }


    /// [`MemoryVfs`] wrapper counting `read` calls to observe cache hits.
    struct CountingVfs {
        inner: MemoryVfs,
        reads: AtomicU64,
    }

    impl CountingVfs {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: MemoryVfs::new(),
                reads: AtomicU64::new(0),
            })
        }
        fn reads(&self) -> u64 {
            self.reads.load(Ordering::Relaxed)
        }
    }

    impl Vfs for CountingVfs {
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(path)
        }
        fn is_file(&self, path: &Path) -> bool {
            self.inner.is_file(path)
        }
        fn is_dir(&self, path: &Path) -> bool {
            self.inner.is_dir(path)
        }
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.inner.read(path)
        }
        fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
            self.inner.write(path, data)
        }
        fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
            self.inner.copy(from, to)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_file(path)
        }
        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }
        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir_all(path)
        }
        fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>> {
            self.inner.open_read(path)
        }
    }

    #[test]
    fn cached_vfs_caches_reads_and_invalidates_on_mutation() {
        let inner = CountingVfs::new();
        let cached = CachedVfs::with_limits(inner.clone(), 4096, 4096);
        let p = Path::new("/g/savedata/datasc.ksd");
        assert!(cached.read(p).is_err());
        inner.inner.write(p, b"v1").unwrap();
        assert_eq!(cached.read(p).unwrap(), b"v1");
        assert_eq!(cached.read(p).unwrap(), b"v1");
        assert_eq!(inner.reads(), 2);
        assert_eq!(cached.stats(), (1, 2));

        // Writing through the cache invalidates the entry.
        cached.write(p, b"v2").unwrap();
        assert_eq!(cached.read(p).unwrap(), b"v2");
        assert_eq!(inner.reads(), 3);

        // copy() invalidates the destination.
        let d = Path::new("/g/dst.bin");
        cached.write(Path::new("/g/src.bin"), b"src").unwrap();
        cached.write(d, b"old").unwrap();
        assert_eq!(cached.read(d).unwrap(), b"old");
        cached.copy(Path::new("/g/src.bin"), d).unwrap();
        assert_eq!(cached.read(d).unwrap(), b"src");

        // remove_file() invalidates the entry.
        cached.remove_file(d).unwrap();
        assert!(cached.read(d).is_err());

        // remove_dir_all() invalidates every cached file below it.
        let nested = Path::new("/g/savedata/a.ksd");
        cached.write(nested, b"a").unwrap();
        assert_eq!(cached.read(nested).unwrap(), b"a");
        cached.remove_dir_all(Path::new("/g/savedata")).unwrap();
        inner.inner.write(nested, b"a2").unwrap();
        assert_eq!(cached.read(nested).unwrap(), b"a2");
    }

    #[test]
    fn cached_vfs_evicts_lru_and_skips_large_entries() {
        let inner = CountingVfs::new();
        // Total 32 bytes, single entry limit 16 bytes.
        let cached = CachedVfs::with_limits(inner.clone(), 32, 16);
        let a = Path::new("/l/a");
        let b = Path::new("/l/b");
        let c = Path::new("/l/c");
        cached.write(a, &[1u8; 16]).unwrap();
        cached.write(b, &[2u8; 16]).unwrap();
        cached.write(c, &[3u8; 16]).unwrap();
        assert_eq!(cached.read(a).unwrap(), vec![1u8; 16]);
        assert_eq!(cached.read(b).unwrap(), vec![2u8; 16]);
        assert_eq!(cached.read(a).unwrap(), vec![1u8; 16]); // a is MRU now
        assert_eq!(cached.read(c).unwrap(), vec![3u8; 16]); // evicts b (LRU)
        assert_eq!(inner.reads(), 3);
        assert_eq!(cached.read(b).unwrap(), vec![2u8; 16]); // refetched
        assert_eq!(inner.reads(), 4);
        // Files above the entry limit bypass the cache.
        let big = Path::new("/l/big");
        cached.write(big, &[9u8; 24]).unwrap();
        let _ = cached.read(big).unwrap();
        let _ = cached.read(big).unwrap();
        assert_eq!(inner.reads(), 6);
    }

}
