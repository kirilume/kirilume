//! Built-in XP3 archive extraction/content filter (`plugins/xp3filter.cpp` semantics).
//!
//! Mirrors the original internal `xp3filter.dll` plugin: if the project
//! directory contains `xp3filter.tjs`, the script runs in its own isolated
//! `tjs2::Vm` exposing `Debug`, `System`, `Storages` and the
//! `CBinaryAccessor` buffer object. The script registers its decoder via
//! `Storages.setXP3ArchiveExtractionFilter`; archive reads apply it per
//! segment chunk (`TVPXP3ArchiveExtractionFilter` / `TVPXP3ArchiveContentFilter`
//! in `core/archive/XP3Archive.cpp`).

mod accessor;
mod env;

use krkr_core::util::Instant;

use krkr_core::filesystem::xp3filter::{Xp3ExtractionFilterInfo, Xp3FilterHook};
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{TjsThrow, Value, Vm};

use accessor::{BinaryAccessorState, BINARY_ACCESSOR_CLASS};
use env::FilterHostInfo;

fn err_text(e: &TjsThrow) -> String {
    let mut s = e.message();
    if !e.trace().is_empty() {
        s.push('\n');
        s.push_str(&e.trace_string());
    }
    s
}

struct FilterVm {
    vm: Vm,
    extraction: Option<Value>,
    content: Option<Value>,
}

impl FilterVm {
    fn build(script: &str, host: FilterHostInfo) -> Result<Self, String> {
        let empty = tjs2::compile("").map_err(|e| e.to_string())?;
        let mut vm = Vm::new(empty);
        vm.set_host(host);
        for def in [
            &env::FILTER_STORAGES_CLASS,
            &env::FILTER_DEBUG_CLASS,
            &env::FILTER_SYSTEM_CLASS,
        ] {
            vm.register_native_class(def)
                .map_err(|e| format!("xp3filter: register {}: {}", def.name, err_text(&e)))?;
        }
        vm.eval_source(script)
            .map_err(|e| format!("xp3filter.tjs: {}", err_text(&e)))?;
        let extraction = match vm.get_global(env::EXTRACTION_CB_GLOBAL) {
            Value::Object(_) => Some(vm.get_global(env::EXTRACTION_CB_GLOBAL)),
            _ => None,
        };
        let content = match vm.get_global(env::CONTENT_CB_GLOBAL) {
            Value::Object(_) => Some(vm.get_global(env::CONTENT_CB_GLOBAL)),
            _ => None,
        };
        Ok(FilterVm {
            vm,
            extraction,
            content,
        })
    }

    fn extract(
        &mut self,
        info: &mut Xp3ExtractionFilterInfo<'_>,
        ctx: &mut Value,
    ) -> Result<(), String> {
        let Some(cb) = self.extraction.clone() else {
            return Ok(());
        };
        let len = info.buffer.len() as i64;
        let buff = std::mem::take(info.buffer);
        let buf_obj = self
            .vm
            .new_native_instance(
                &BINARY_ACCESSOR_CLASS,
                Box::new(BinaryAccessorState { buff, ptr: 0 }),
            )
            .map_err(|e| format!("xp3filter: create buffer object: {}", err_text(&e)))?;
        let args = vec![
            Value::Integer(info.file_hash as i64),
            Value::Integer(info.offset as i64),
            Value::Object(buf_obj),
            Value::Integer(len),
            Value::string(info.file_name.to_string()),
            ctx.clone(),
        ];
        let call_res = self.vm.call_value(cb, None, args);
        let recovered = self
            .vm
            .native_state_mut::<BinaryAccessorState>(buf_obj)
            .map(|st| std::mem::take(&mut st.buff));
        match recovered {
            Ok(b) => *info.buffer = b,
            Err(e) => {
                return Err(format!(
                    "xp3filter: recover buffer object: {}",
                    err_text(&e)
                ))
            }
        }
        call_res
            .map(|_| ())
            .map_err(|e| format!("xp3filter script error: {}", err_text(&e)))
    }

    fn content(
        &mut self,
        filepath: &str,
        archivename: &str,
        filesize: u64,
        ctx: &mut Value,
    ) -> Result<i64, String> {
        let Some(cb) = self.content.clone() else {
            return Ok(0);
        };
        let args = vec![
            Value::string(filepath.to_string()),
            Value::string(archivename.to_string()),
            Value::Integer(filesize as i64),
        ];
        let result = self
            .vm
            .call_value(cb, None, args)
            .map_err(|e| format!("xp3filter content script error: {}", err_text(&e)))?;
        if let Value::Object(_) = &result {
            let ret = self
                .vm
                .get_index(&result, &Value::Integer(0))
                .unwrap_or(Value::Void);
            let new_ctx = self
                .vm
                .get_index(&result, &Value::Integer(1))
                .unwrap_or(Value::Void);
            *ctx = new_ctx;
            Ok(tjs2::ops::to_integer(&ret))
        } else {
            Ok(0)
        }
    }
}

/// Built-in `xp3filter.tjs` decoder, owned by the storage manager.
pub struct Xp3Filter {
    script: String,
    host_info: FilterHostInfo,
    vm: Option<FilterVm>,
    init_error: Option<String>,
}

impl Xp3Filter {
    pub fn new(
        script: String,
        base_dir: String,
        data_path: String,
        exe_name: String,
        title: String,
        version: String,
        os_name: String,
        platform_name: String,
        started: Instant,
    ) -> Self {
        Xp3Filter {
            script,
            host_info: FilterHostInfo::new(
                started,
                base_dir,
                data_path,
                exe_name,
                title,
                version,
                os_name,
                platform_name,
            ),
            vm: None,
            init_error: None,
        }
    }

    /// Lazily create the decoder VM on first use (`FetchXP3Decoder` /
    /// `AddXP3Decoder` in the original plugin).
    fn ensure_vm(&mut self) -> Result<Option<&mut FilterVm>, String> {
        if self.vm.is_none() && self.init_error.is_none() {
            match FilterVm::build(&self.script, self.host_info.clone()) {
                Ok(vm) => self.vm = Some(vm),
                Err(e) => self.init_error = Some(e),
            }
        }
        if let Some(err) = &self.init_error {
            return Err(err.clone());
        }
        Ok(self.vm.as_mut())
    }

    pub fn extract(
        &mut self,
        info: &mut Xp3ExtractionFilterInfo<'_>,
        ctx: &mut Value,
    ) -> Result<(), String> {
        match self.ensure_vm()? {
            Some(vm) => vm.extract(info, ctx),
            None => Ok(()),
        }
    }

    pub fn content(
        &mut self,
        filepath: &str,
        archivename: &str,
        filesize: u64,
        ctx: &mut Value,
    ) -> Result<i64, String> {
        match self.ensure_vm()? {
            Some(vm) => vm.content(filepath, archivename, filesize, ctx),
            None => Ok(0),
        }
    }
}

impl Xp3FilterHook for Xp3Filter {
    fn extract(
        &mut self,
        info: &mut Xp3ExtractionFilterInfo<'_>,
        ctx: &mut Value,
    ) -> Result<(), String> {
        Xp3Filter::extract(self, info, ctx)
    }

    fn content(
        &mut self,
        filepath: &str,
        archivename: &str,
        filesize: u64,
        ctx: &mut Value,
    ) -> Result<i64, String> {
        Xp3Filter::content(self, filepath, archivename, filesize, ctx)
    }
}

/// Create a `CBinaryAccessor` native object wrapping `bytes` (used by
/// plugins that need the original byte-buffer callback contract, e.g.
/// emoteplayer's `setEmotePSBDecryptFunc`).
pub fn create_binary_accessor(vm: &mut Vm, bytes: Vec<u8>) -> Result<tjs2::ObjId, TjsThrow> {
    vm.new_native_instance(
        &BINARY_ACCESSOR_CLASS,
        Box::new(BinaryAccessorState {
            buff: bytes,
            ptr: 0,
        }),
    )
}

/// Copy the current bytes out of a `CBinaryAccessor` object.
pub fn binary_accessor_bytes(vm: &Vm, id: tjs2::ObjId) -> Option<Vec<u8>> {
    vm.native_state::<BinaryAccessorState>(id)
        .ok()
        .map(|st| st.buff.clone())
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    let script = {
        let vm = ctx.vm();
        let Some(h) = host_handle(vm) else {
            return Ok(());
        };
        let path = h.borrow().storage.base_dir.join("xp3filter.tjs");
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(());
        };
        krkr_core::filesystem::storage::decode_text_file(&bytes, None)
    };
    if script.is_empty() {
        return Ok(());
    }
    let (base_dir, save_dir, project_data, title, version, os_name, platform_name, started) = {
        let h = host_handle(ctx.vm()).ok_or_else(|| TjsThrow::error("host not available"))?;
        let hb = h.borrow();
        (
            hb.storage.base_dir_str.clone(),
            hb.storage.save_dir_str.clone(),
            hb.storage.project_data_str.clone(),
            hb.title.clone(),
            hb.version_string.clone(),
            hb.os_name.clone(),
            hb.platform_name.clone(),
            hb.started,
        )
    };
    let filter = Xp3Filter::new(
        script,
        base_dir,
        save_dir,
        project_data,
        title,
        version,
        os_name,
        platform_name,
        started,
    );
    ctx.register_xp3_filter_hook(Box::new(filter))?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "xp3filter.dll",
    register,
    unregister: None,
};
