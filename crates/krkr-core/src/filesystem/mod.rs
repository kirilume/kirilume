//! Filesystem and archive storage (XP3 container + loose file resolution).

pub mod archive;
pub mod lz4;
pub mod psbfile;
pub mod storage;
pub mod vfs;
pub mod xp3filter;

pub use storage::StorageManager;
pub use vfs::{CachedReadAt, CachedVfs, FileReadAt, MemoryReadAt, MemoryVfs, NativeVfs, ReadAt, Vfs};
