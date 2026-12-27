//! Filesystem and archive storage (XP3 container + loose file resolution).

pub mod archive;
pub mod lz4;
pub mod psbfile;
pub mod storage;
pub mod xp3filter;

pub use storage::StorageManager;
