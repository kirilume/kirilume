//! OPFS backend for the storage layer (wasm32 only).
//!
//! The browser's Origin Private File System is only reachable synchronously
//! through `FileSystemSyncAccessHandle`, which is available in dedicated
//! workers. The JS worker (`crates/krkr-web/web/game-worker.js`) boots this
//! module's host: it walks the OPFS tree, opens a sync access handle per
//! existing file, seeds the game files, and then instantiates the wasm that
//! calls into this backend.
//!
//! Imports resolve to `globalThis.__krkr_opfs`, a JS object the worker
//! installs before calling into the wasm module (JS-native types: strings /
//! Uint8Array / BigInt).
//!
//! Coherence model (no JS promises on the Rust side):
//! - writes, copies and removals are applied to an in-memory overlay first
//!   and persisted by the JS side (existing handles persist synchronously via
//!   `truncate + write + flush`; new files/removals are queued on the JS
//!   worker's promise chain);
//! - reads check the overlay (written bytes or tombstone) before the JS
//!   snapshot of OPFS files.
//!
//! The OPFS tree is the source of truth across reloads: files written by a
//! previous session are present in the worker's pre-opened handle map.

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{normalize_path, ReadAt, Vfs};

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    /// Persist a full file write; returns 0 on success, negative on error.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_write_file)]
    fn opfs_write_file(path: &str, data: &[u8]) -> i32;
    /// Read a whole file; `None` when the file is unknown.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_read_file)]
    fn opfs_read_file(path: &str) -> Option<Vec<u8>>;
    /// Random-access read of `len` bytes at `offset`; `None` when unknown.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_read_at)]
    fn opfs_read_at(path: &str, offset: i64, len: usize) -> Option<Vec<u8>>;
    /// Size of a pre-existing OPFS file, or -1 when unknown.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_file_size)]
    fn opfs_file_size(path: &str) -> i64;
    /// Remove a file (queued when the handle is not open yet).
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_remove_file)]
    fn opfs_remove_file(path: &str) -> i32;
    /// Recursively remove a directory (queued).
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_remove_dir)]
    fn opfs_remove_dir(path: &str) -> i32;
    /// Whether a file exists in the worker's OPFS snapshot.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_exists_file)]
    fn opfs_exists_file(path: &str) -> i32;
    /// Names of the OPFS files directly inside `path`.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_list_dir)]
    fn opfs_list_dir(path: &str) -> Vec<String>;
    /// Log a UTF-8 message through the JS host console.
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_log)]
    fn opfs_log(msg: &str);
    /// Monotonic milliseconds (`performance.now()`).
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_now_ms)]
    fn opfs_now_ms() -> f64;
    /// Wall-clock milliseconds since the Unix epoch (`Date.now()`).
    #[wasm_bindgen(js_namespace = ["globalThis", "__krkr_opfs"], js_name = opfs_unix_ms)]
    fn opfs_unix_ms() -> f64;
}

/// Key form used for paths crossing into JS: forward slashes, no `./`,
/// no drive/root prefixes (OPFS paths are relative to the storage root).
fn opfs_key(path: &Path) -> String {
    let mut out = String::new();
    for c in normalize_path(path).components() {
        if let Component::Normal(part) = c {
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&part.to_string_lossy());
        }
    }
    out
}

pub fn js_log(msg: &str) {
    opfs_log(msg)
}

pub fn js_now_ms() -> f64 {
    opfs_now_ms()
}

pub fn js_unix_ms() -> f64 {
    opfs_unix_ms()
}

fn js_exists(key: &str) -> bool {
    opfs_exists_file(key) > 0
}

fn js_size(key: &str) -> i64 {
    opfs_file_size(key)
}

/// OPFS-backed [`Vfs`]. See the module docs for the coherence model.
pub struct OpfsVfs {
    /// `Some(bytes)` = written this session, `None` = removed this session.
    overlay: Mutex<HashMap<PathBuf, Option<Vec<u8>>>>,
}

impl OpfsVfs {
    pub fn new() -> Self {
        Self {
            overlay: Mutex::new(HashMap::new()),
        }
    }

    fn overlay_get(&self, key: &Path) -> Option<Option<Vec<u8>>> {
        self.overlay.lock().ok()?.get(key).cloned()
    }
}

impl Default for OpfsVfs {
    fn default() -> Self {
        Self::new()
    }
}

impl Vfs for OpfsVfs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(normalize_path(path))
    }

    fn is_file(&self, path: &Path) -> bool {
        let key = normalize_path(path);
        if let Some(entry) = self.overlay_get(&key) {
            return entry.is_some();
        }
        js_exists(&opfs_key(&key))
    }

    fn is_dir(&self, _path: &Path) -> bool {
        // OPFS directories are implicit here (like MemoryVfs).
        true
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let key = normalize_path(path);
        if let Some(entry) = self.overlay_get(&key) {
            return entry.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "opfs vfs: file removed")
            });
        }
        match opfs_read_file(&opfs_key(&key)) {
            Some(bytes) => Ok(bytes),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "opfs vfs: file not found",
            )),
        }
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let key = normalize_path(path);
        if let Ok(mut overlay) = self.overlay.lock() {
            overlay.insert(key.clone(), Some(data.to_vec()));
        }
        if opfs_write_file(&opfs_key(&key), data) < 0 {
            return Err(io::Error::other("opfs vfs: write failed"));
        }
        Ok(())
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        let data = self.read(from)?;
        let len = data.len() as u64;
        self.write(to, &data)?;
        Ok(len)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let key = normalize_path(path);
        let existed = match self.overlay_get(&key) {
            Some(Some(_)) => true,
            Some(None) => false,
            None => js_exists(&opfs_key(&key)),
        };
        if !existed {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "opfs vfs: file not found",
            ));
        }
        if let Ok(mut overlay) = self.overlay.lock() {
            overlay.insert(key.clone(), None);
        }
        opfs_remove_file(&opfs_key(&key));
        Ok(())
    }

    fn create_dir_all(&self, _path: &Path) -> io::Result<()> {
        // Directories are created lazily by the JS persistence queue.
        Ok(())
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let key = normalize_path(path);
        if let Ok(mut overlay) = self.overlay.lock() {
            for (k, v) in overlay.iter_mut() {
                if k.starts_with(&key) {
                    *v = None;
                }
            }
        }
        opfs_remove_dir(&opfs_key(&key));
        Ok(())
    }

    fn open_read(&self, path: &Path) -> io::Result<Arc<dyn ReadAt>> {
        let key = normalize_path(path);
        if let Some(entry) = self.overlay_get(&key) {
            let bytes = entry.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "opfs vfs: file removed")
            })?;
            return Ok(Arc::new(crate::MemoryReadAt::new(bytes)));
        }
        let js_key = opfs_key(&key);
        let size = js_size(&js_key);
        if size < 0 {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "opfs vfs: file not found",
            ));
        }
        Ok(Arc::new(OpfsReadAt {
            key: js_key,
            len: size as u64,
        }))
    }

    fn list_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        let key = opfs_key(&normalize_path(path));
        let mut out = opfs_list_dir(&key);
        out.sort();
        Ok(out)
    }
}

/// Random-access reader over an OPFS file (used to mount XP3 archives).
pub struct OpfsReadAt {
    key: String,
    len: u64,
}

impl ReadAt for OpfsReadAt {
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
        match opfs_read_at(&self.key, offset as i64, size) {
            Some(buf) if buf.len() == size => Ok(buf),
            Some(buf) => Err(format!(
                "XP3 read failed: short read {}/{}",
                buf.len(),
                size
            )),
            None => Err("XP3 read failed: opfs".to_string()),
        }
    }
}
