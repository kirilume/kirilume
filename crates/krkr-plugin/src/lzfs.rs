//! `lzfs.dll` plugin: registers the `lzfs://` storage media that transparently
//! unwraps LZ4 frames (`plugins/lzfs.cpp`).

use std::sync::Arc;

use krkr_core::filesystem::lz4::{decompress_lz4_frame, is_lz4_frame};
use krkr_core::main::plugin::{
    storage_exists_vm, storage_read_vm, storage_write_vm, StorageMedia,
};
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{TjsThrow, Vm};

fn strip(name: &str) -> &str {
    let s = name.strip_prefix("./").unwrap_or(name);
    s
}

struct LzfsMedia;

impl StorageMedia for LzfsMedia {
    fn name(&self) -> &'static str {
        "lzfs"
    }

    fn exists(&self, vm: &mut Vm, path: &str) -> bool {
        storage_exists_vm(vm, strip(path))
    }

    fn read(&self, vm: &mut Vm, path: &str) -> Option<Vec<u8>> {
        let raw = storage_read_vm(vm, strip(path))?;
        if is_lz4_frame(&raw) {
            decompress_lz4_frame(&raw).ok()
        } else {
            Some(raw)
        }
    }

    fn write(&self, vm: &mut Vm, path: &str, data: &[u8]) -> Result<(), TjsThrow> {
        storage_write_vm(vm, strip(path), data).map_err(TjsThrow::error)
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_storage_media(Arc::new(LzfsMedia))
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "lzfs.dll",
    register,
    unregister: None,
};
