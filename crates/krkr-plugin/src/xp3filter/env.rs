//! Native classes exposed to the isolated `xp3filter.tjs` decoder VM.
//!
//! The reference plugin creates a separate `tTJS` engine for the decoder and
//! registers the `Debug`, `System` and `Storages` native classes, adding the
//! two `Storages.setXP3Archive*Filter` registration methods. The decoder VM
//! must not depend on the main script VM (filtering runs synchronously inside
//! archive reads), so these self-contained classes cover the subset used by
//! filter scripts.

use krkr_core::util::Instant;

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

pub const EXTRACTION_CB_GLOBAL: &str = "__krkr_xp3_extraction_filter_cb";
pub const CONTENT_CB_GLOBAL: &str = "__krkr_xp3_content_filter_cb";

#[derive(Clone)]
pub struct FilterHostInfo {
    pub start: Instant,
    pub base_dir: String,
    pub data_path: String,
    pub exe_name: String,
    pub title: String,
    pub version: String,
    pub os_name: String,
    pub platform_name: String,
}

impl tjs2::NativeState for FilterHostInfo {}

impl FilterHostInfo {
    pub fn new(
        start: Instant,
        base_dir: String,
        data_path: String,
        exe_name: String,
        title: String,
        version: String,
        os_name: String,
        platform_name: String,
    ) -> Self {
        FilterHostInfo {
            start,
            base_dir,
            data_path,
            exe_name,
            title,
            version,
            os_name,
            platform_name,
        }
    }
}

fn noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

// --- Storages --------------------------------------------------------------

fn storages_set_extraction(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    vm.put_global(EXTRACTION_CB_GLOBAL, args[0].clone());
    Ok(Value::Void)
}

fn storages_set_content(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    vm.put_global(CONTENT_CB_GLOBAL, args[0].clone());
    Ok(Value::Void)
}

fn storages_set_text_encoding(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class FilterStorages: FILTER_STORAGES_CLASS {
        name: "Storages";
        state: ();
        members: {
            (method "finalize" => noop),
            (static method "setXP3ArchiveExtractionFilter" => storages_set_extraction),
            (static method "setXP3ArchiveContentFilter" => storages_set_content),
            (static method "setTextEncoding" => storages_set_text_encoding),
        }
    }
}

// --- Debug -----------------------------------------------------------------

fn debug_print(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = args
        .iter()
        .map(tjs2::ops::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    println!("{}", text);
    Ok(Value::Void)
}

native_class! {
    class FilterDebug: FILTER_DEBUG_CLASS {
        name: "Debug";
        state: ();
        members: {
            (method "finalize" => noop),
            (static method "message" => debug_print),
            (static method "notice" => debug_print),
            (static method "logAsError" => debug_print),
        }
    }
}

// --- System ----------------------------------------------------------------

fn host_info(vm: &Vm) -> Result<&FilterHostInfo, TjsThrow> {
    vm.host::<FilterHostInfo>()
        .ok_or_else(|| TjsThrow::error("host not available"))
}

fn sys_get_tick_count(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::Integer(info.start.elapsed().as_millis() as i64))
}

fn sys_get_base_path(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.base_dir.clone()))
}

fn sys_get_data_path(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.data_path.clone()))
}

fn sys_get_exe_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.exe_name.clone()))
}

fn sys_get_title(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.title.clone()))
}

fn sys_get_version_string(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.version.clone()))
}

fn sys_get_os_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.os_name.clone()))
}

fn sys_get_platform_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let info = host_info(vm)?;
    Ok(Value::string(info.platform_name.clone()))
}

native_class! {
    class FilterSystem: FILTER_SYSTEM_CLASS {
        name: "System";
        state: ();
        members: {
            (method "finalize" => noop),
            (static method "getTickCount" => sys_get_tick_count),
            (static getter "exePath" => sys_get_base_path),
            (static getter "dataPath" => sys_get_data_path),
            (static getter "personalPath" => sys_get_base_path),
            (static getter "appDataPath" => sys_get_base_path),
            (static getter "savedGamesPath" => sys_get_base_path),
            (static getter "exeName" => sys_get_exe_name),
            (static getter "title" => sys_get_title),
            (static getter "versionString" => sys_get_version_string),
            (static getter "osName" => sys_get_os_name),
            (static getter "platformName" => sys_get_platform_name),
        }
    }
}
