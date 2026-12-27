//! `fstat.dll` plugin: filesystem helpers attached to `Storages`, the
//! `TemporaryFiles` class and `FILE_ATTRIBUTE_*` globals, ported from
//! `plugins/fstat.cpp`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    native_class, MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm,
};

fn bad_params() -> TjsThrow {
    TjsThrow::error("too few arguments")
}

fn arg_str(args: &[Value], idx: usize) -> String {
    tjs2::ops::to_string(args.get(idx).unwrap_or(&Value::Void))
}

fn arg_int(args: &[Value], idx: usize) -> i64 {
    tjs2::ops::to_integer(args.get(idx).unwrap_or(&Value::Void))
}

fn arg_bool(args: &[Value], idx: usize) -> bool {
    args.get(idx).map(tjs2::ops::truthy).unwrap_or(false)
}

fn require_dir_slash(dir: &str) -> Result<(), TjsThrow> {
    if !dir.ends_with('/') {
        return Err(TjsThrow::error(
            "'/' must be specified at the end of given directory name.",
        ));
    }
    Ok(())
}

fn local_path(vm: &Vm, name: &str) -> Option<PathBuf> {
    let h = host_handle(vm)?;
    let hb = h.borrow();
    let norm = hb.storage.normalize_name(name);
    let trimmed = norm.trim_end_matches('/');
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        Some(p)
    } else {
        Some(hb.storage.base_dir.join(trimmed))
    }
}

fn existing_local(vm: &Vm, name: &str) -> Option<PathBuf> {
    if let Some(h) = host_handle(vm) {
        if let Some(p) = h.borrow().storage.local_accessible_path(name) {
            return Some(p);
        }
    }
    let p = local_path(vm, name)?;
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn normalize_storage_name(vm: &Vm, name: &str) -> String {
    if let Some(h) = host_handle(vm) {
        h.borrow().storage.normalize_name(name)
    } else {
        name.replace('\\', "/")
    }
}

fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    }
}

fn meta_times(md: &fs::Metadata) -> (i64, i64, i64) {
    let m = md.modified().ok().map(unix_secs).unwrap_or(0);
    let c = md.created().ok().map(unix_secs).unwrap_or(0);
    let a = md.accessed().ok().map(unix_secs).unwrap_or(0);
    (m, a, c)
}

fn make_date(vm: &mut Vm, secs: i64) -> Value {
    if secs <= 0 {
        return Value::Void;
    }
    let val = match vm.eval_expression_with_this("new Date()", None) {
        Ok(v) => v,
        Err(_) => return Value::Void,
    };
    if let Value::Object(id) = &val {
        let _ = vm.call_method(Value::Object(*id), "setTime", vec![Value::Integer(secs)]);
    }
    val
}

fn dict_set(vm: &mut Vm, dict: ObjId, key: &str, val: Value) {
    let _ = vm.set_prop_value(&Value::Object(dict), key, val);
}

fn st_fstat(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    // Local file/directory first.
    let local = local_path(vm, &name);
    let md = local.as_ref().and_then(|p| fs::metadata(p).ok());
    if let Some(md) = md {
        let dict = tjs2::new_dictionary(vm).as_object().unwrap();
        if md.is_file() {
            dict_set(vm, dict, "size", Value::Integer(md.len() as i64));
        }
        let (m, a, c) = meta_times(&md);
        let dv = make_date(vm, m);
        dict_set(vm, dict, "mtime", dv);
        let dv = make_date(vm, c);
        dict_set(vm, dict, "ctime", dv);
        let dv = make_date(vm, a);
        dict_set(vm, dict, "atime", dv);
        return Ok(Value::Object(dict));
    }
    // Archive / virtual storage member: only size is reported.
    let (exists, data) = {
        let h = match host_handle(vm) {
            Some(h) => h,
            None => return Ok(Value::Void),
        };
        let hb = h.borrow();
        (hb.storage.exists(&name), hb.storage.read(&name))
    };
    if exists {
        let dict = tjs2::new_dictionary(vm).as_object().unwrap();
        if let Some(d) = data {
            dict_set(vm, dict, "size", Value::Integer(d.len() as i64));
            return Ok(Value::Object(dict));
        }
    }
    let dict = tjs2::new_dictionary(vm).as_object().unwrap();
    dict_set(vm, dict, "size", Value::Void);
    dict_set(vm, dict, "mtime", Value::Void);
    dict_set(vm, dict, "ctime", Value::Void);
    dict_set(vm, dict, "atime", Value::Void);
    Ok(Value::Object(dict))
}

fn st_get_time(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let p = local_path(vm, &name);
    let md = p.as_ref().and_then(|p| fs::metadata(p).ok());
    let dict = tjs2::new_dictionary(vm).as_object().unwrap();
    if let Some(md) = md {
        let (m, a, c) = meta_times(&md);
        let dv = make_date(vm, m);
        dict_set(vm, dict, "mtime", dv);
        let dv = make_date(vm, c);
        dict_set(vm, dict, "ctime", dv);
        let dv = make_date(vm, a);
        dict_set(vm, dict, "atime", dv);
    } else {
        dict_set(vm, dict, "mtime", Value::Void);
        dict_set(vm, dict, "ctime", Value::Void);
        dict_set(vm, dict, "atime", Value::Void);
    }
    Ok(Value::Object(dict))
}

fn set_modified_time(path: &Path, secs: i64) -> bool {
    if secs < 0 {
        return false;
    }
    let Some(time) = UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs as u64)) else {
        return false;
    };
    let Ok(f) = fs::OpenOptions::new().write(true).open(path) else {
        return false;
    };
    f.set_times(fs::FileTimes::new().set_modified(time)).is_ok()
}

fn st_set_time(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let Some(dict_id) = args[1].as_object() else {
        return Ok(Value::bool(true));
    };
    let mtime = vm
        .get_prop_value(&Value::Object(dict_id), "mtime")
        .unwrap_or(Value::Void);
    let mut secs = 0i64;
    if let Value::Object(mid) = mtime {
        if let Ok(Value::Integer(t)) =
            vm.call_method(Value::Object(mid), "getTime", Vec::new())
        {
            secs = t;
        }
    }
    if let Some(p) = existing_local(vm, &name).or_else(|| local_path(vm, &name)) {
        set_modified_time(&p, secs);
    }
    Ok(Value::bool(true))
}

fn st_get_last_modified(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let secs = existing_local(vm, &name)
        .and_then(|p| fs::metadata(p).ok())
        .and_then(|md| md.modified().ok().map(unix_secs))
        .unwrap_or(0);
    Ok(Value::Integer(secs))
}

fn st_set_last_modified(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let secs = arg_int(args, 1);
    let ok = local_path(vm, &name)
        .map(|p| set_modified_time(&p, secs))
        .unwrap_or(false);
    Ok(Value::bool(ok))
}

fn st_export_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let src = arg_str(args, 0);
    let dst = arg_str(args, 1);
    let data = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let data = h.borrow().storage.read(&src);
        data
    };
    let data = data.ok_or_else(|| TjsThrow::error(format!("cannot open readfile: {}", src)))?;
    let p = local_path(vm, &dst)
        .ok_or_else(|| TjsThrow::error(format!("cannot open storefile: {}", dst)))?;
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&p, &data)
        .map_err(|_| TjsThrow::error(format!("cannot open storefile: {}", dst)))?;
    Ok(Value::Void)
}

fn st_truncate_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let size = arg_int(args, 1).max(0) as u64;
    let ok = existing_local(vm, &name)
        .and_then(|p| fs::OpenOptions::new().write(true).open(p).ok())
        .map(|f| f.set_len(size).is_ok())
        .unwrap_or(false);
    Ok(Value::bool(ok))
}

fn st_clear_storage_caches(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().storage.clear_caches();
    }
    Ok(Value::Void)
}

fn dirlist_common(
    vm: &mut Vm,
    args: &[Value],
    detailed: bool,
) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = arg_str(args, 0);
    require_dir_slash(&dir)?;
    let p = local_path(vm, &dir);
    let mut items = Vec::new();
    if let Some(p) = p {
        if p.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                    if !detailed {
                        items.push(Value::string(name));
                        continue;
                    }
                    let md = ent.metadata().ok();
                    let dict = tjs2::new_dictionary(vm).as_object().unwrap();
                    dict_set(vm, dict, "name", Value::string(name));
                    let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    let size = if is_dir {
                        0
                    } else {
                        md.as_ref().map(|m| m.len() as i64).unwrap_or(0)
                    };
                    dict_set(vm, dict, "size", Value::Integer(size));
                    let attrib = md
                        .as_ref()
                        .map(file_attributes_meta)
                        .unwrap_or(0) as i64;
                    dict_set(vm, dict, "attrib", Value::Integer(attrib));
                    let (m, a, c) = md
                        .as_ref()
                        .map(meta_times)
                        .unwrap_or((0, 0, 0));
                    let ctime = if md.is_some() { c } else { m };
                    let atime = if md.is_some() { a } else { m };
                    dict_set(vm, dict, "mtime", Value::Integer(m));
                    dict_set(vm, dict, "ctime", Value::Integer(ctime));
                    dict_set(vm, dict, "atime", Value::Integer(atime));
                    items.push(Value::Object(dict));
                }
            }
        }
    }
    Ok(tjs2::new_array(vm, items))
}

fn st_dirlist(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dirlist_common(vm, args, false)
}

fn st_dirlist_ex(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dirlist_common(vm, args, true)
}

fn collect_dirtree(
    path: &Path,
    subdir: &str,
    out: &mut Vec<String>,
    dironly: bool,
) {
    if !path.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if ent.path().is_dir() {
            let full = format!("{}{}/", subdir, name);
            out.push(full.clone());
            collect_dirtree(&ent.path(), &full, out, dironly);
        } else if !dironly {
            out.push(format!("{}{}", subdir, name));
        }
    }
}

fn st_dirtree(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = format!("{}/", arg_str(args, 0));
    let dironly = arg_bool(args, 1);
    let mut names = Vec::new();
    if let Some(p) = local_path(vm, &dir) {
        collect_dirtree(&p, "", &mut names, dironly);
    }
    let items = names.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

fn st_remove_directory(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = arg_str(args, 0);
    require_dir_slash(&dir)?;
    let ok = local_path(vm, &dir)
        .map(|p| remove_tree(&p))
        .unwrap_or(false);
    Ok(Value::bool(ok))
}

fn remove_tree(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    if path.is_dir() {
        fs::remove_dir_all(path).is_ok()
    } else {
        fs::remove_file(path).is_ok()
    }
}

fn st_create_directory(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = arg_str(args, 0);
    require_dir_slash(&dir)?;
    let ok = local_path(vm, &dir)
        .map(|p| fs::create_dir_all(&p).is_ok())
        .unwrap_or(false);
    Ok(Value::bool(ok))
}

fn st_create_directory_no_normalize(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = arg_str(args, 0);
    require_dir_slash(&dir)?;
    let p = PathBuf::from(dir.replace('\\', "/"));
    let p = if p.is_absolute() {
        p
    } else {
        match host_handle(vm) {
            Some(h) => h.borrow().storage.base_dir.join(p),
            None => p,
        }
    };
    Ok(Value::bool(fs::create_dir_all(&p).is_ok()))
}

fn st_change_directory(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}

fn file_attributes_meta(md: &fs::Metadata) -> u16 {
    let mut attr = 0u16;
    if md.is_dir() {
        attr |= 0x10;
    }
    if md.permissions().readonly() {
        attr |= 0x01;
    }
    attr
}

fn file_attributes_path(p: &Path) -> u16 {
    match fs::metadata(p) {
        Ok(md) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                let wa = md.file_attributes();
                let mut attr = 0u16;
                if wa & 0x10 != 0 {
                    attr |= 0x10;
                }
                if wa & 0x01 != 0 {
                    attr |= 0x01;
                }
                attr
            }
            #[cfg(not(windows))]
            {
                file_attributes_meta(&md)
            }
        }
        Err(_) => 0xFFFF,
    }
}

fn set_readonly_path(p: &Path, readonly: bool) -> bool {
    let Ok(md) = fs::metadata(p) else {
        return false;
    };
    let mut perm = md.permissions();
    if perm.readonly() != readonly {
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(readonly);
        fs::set_permissions(p, perm).is_ok()
    } else {
        true
    }
}

fn st_set_file_attributes(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if len_lt(args, 1) {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let attr = arg_int(args, 1) as u16;
    let Some(p) = existing_local(vm, &name).or_else(|| local_path(vm, &name)) else {
        return Ok(Value::bool(false));
    };
    if file_attributes_path(&p) == 0xFFFF {
        return Ok(Value::bool(false));
    }
    Ok(Value::bool(set_readonly_path(&p, attr & 1 != 0)))
}

fn st_reset_file_attributes(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let Some(p) = existing_local(vm, &name).or_else(|| local_path(vm, &name)) else {
        return Ok(Value::bool(false));
    };
    if file_attributes_path(&p) == 0xFFFF {
        return Ok(Value::bool(false));
    }
    Ok(Value::bool(set_readonly_path(&p, false)))
}

fn st_get_file_attributes(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let attr = local_path(vm, &name)
        .map(|p| file_attributes_path(&p))
        .unwrap_or(0xFFFF);
    Ok(Value::Integer(attr as i64))
}

fn dict_str(vm: &mut Vm, dict: ObjId, key: &str) -> Option<String> {
    let v = vm
        .get_prop_value(&Value::Object(dict), key)
        .unwrap_or(Value::Void);
    if v.is_void() {
        None
    } else {
        Some(tjs2::ops::to_string(&v))
    }
}

fn st_select_directory(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let Some(dict) = args[0].as_object() else {
        return Ok(Value::Void);
    };
    let caption = dict_str(vm, dict, "caption").unwrap_or_default();
    let initial = dict_str(vm, dict, "initialDir")
        .map(|s| s.replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .and_then(|s| existing_local(vm, &s).or_else(|| local_path(vm, &s)))
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let root = dict_str(vm, dict, "rootDir")
        .map(|s| s.replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .and_then(|s| existing_local(vm, &s).or_else(|| local_path(vm, &s)))
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    if let Some(selected) = pick_directory(&caption, &initial, &root) {
        if !selected.is_empty() {
            let sel_slash = selected.replace('\\', "/");
            let allowed = root.is_empty()
                || sel_slash
                    .to_ascii_lowercase()
                    .starts_with(&root.to_ascii_lowercase());
            if allowed {
                let norm = normalize_storage_name(vm, &sel_slash);
                let _ = vm.set_prop_value(&Value::Object(dict), "name", Value::string(norm));
            }
        }
    }
    Ok(Value::Void)
}

#[cfg(windows)]
fn pick_directory(caption: &str, initial: &str, _root: &str) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct BrowseInfoW {
        hwnd_owner: *mut c_void,
        pidl_root: *const c_void,
        psz_display_name: *mut u16,
        lpsz_title: *const u16,
        ul_flags: u32,
        lpfn: isize,
        l_param: isize,
        i_image: i32,
    }
    #[link(name = "shell32")]
    extern "system" {
        fn SHBrowseForFolderW(bi: *mut BrowseInfoW) -> *mut c_void;
        fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(p: *mut c_void);
    }
    #[link(name = "user32")]
    extern "system" {
        fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    unsafe extern "system" fn browse_cb(
        hwnd: isize,
        msg: u32,
        _lparam: isize,
        data: isize,
    ) -> i32 {
        const BFFM_INITIALIZED: u32 = 1;
        const BFFM_SETSELECTIONW: u32 = 0x0400 + 103;
        if msg == BFFM_INITIALIZED && data != 0 {
            unsafe {
                SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
            }
        }
        0
    }
    let wide = |s: &str| -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let title_s = if caption.is_empty() {
        "Select Folder"
    } else {
        caption
    };
    let title = wide(title_s);
    let initial_w = wide(initial);
    let mut bi = BrowseInfoW {
        hwnd_owner: std::ptr::null_mut(),
        pidl_root: std::ptr::null(),
        psz_display_name: std::ptr::null_mut(),
        lpsz_title: title.as_ptr(),
        ul_flags: 0x0001, // BIF_RETURNONLYFSDIRS
        lpfn: browse_cb as *const () as usize as isize,
        l_param: if initial.is_empty() {
            0
        } else {
            initial_w.as_ptr() as isize
        },
        i_image: 0,
    };
    unsafe {
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
        CoTaskMemFree(pidl);
        if ok == 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(not(windows))]
fn pick_directory(_caption: &str, _initial: &str, _root: &str) -> Option<String> {
    None
}

fn st_is_existent_directory(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let dir = arg_str(args, 0);
    require_dir_slash(&dir)?;
    let is_dir = local_path(vm, &dir)
        .map(|p| p.is_dir())
        .unwrap_or(false);
    Ok(Value::Integer(if is_dir { 1 } else { 0 }))
}

fn copy_path(from: &Path, to: &Path) -> bool {
    if from.is_dir() {
        if to.exists() && !to.is_dir() {
            return false;
        }
        if fs::create_dir_all(to).is_err() {
            return false;
        }
        let Ok(rd) = fs::read_dir(from) else {
            return false;
        };
        for ent in rd.flatten() {
            if !copy_path(&ent.path(), &to.join(ent.file_name())) {
                return false;
            }
        }
        true
    } else if from.is_file() {
        if let Some(parent) = to.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::copy(from, to).is_ok()
    } else {
        false
    }
}

fn st_copy_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let from = arg_str(args, 0);
    let to = arg_str(args, 1);
    let from_placed = host_handle(vm)
        .map(|h| h.borrow().storage.get_placed_path(&from))
        .unwrap_or_default();
    let src = if from_placed.is_empty() {
        None
    } else {
        existing_local(vm, &from_placed)
    };
    let Some(src) = src else {
        return Ok(Value::bool(false));
    };
    let Some(dst) = local_path(vm, &to) else {
        return Ok(Value::bool(false));
    };
    let ok = copy_path(&src, &dst);
    if ok {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().storage.clear_caches();
        }
    }
    Ok(Value::bool(ok))
}

fn st_copy_file_no_normalize(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(bad_params());
    }
    let from = arg_str(args, 0);
    let to = arg_str(args, 1);
    let from_placed = host_handle(vm)
        .map(|h| h.borrow().storage.get_placed_path(&from))
        .unwrap_or_default();
    let src = if from_placed.is_empty() {
        None
    } else {
        existing_local(vm, &from_placed)
    };
    let Some(src) = src else {
        return Ok(Value::bool(false));
    };
    if to.is_empty() {
        return Ok(Value::bool(false));
    }
    let p = PathBuf::from(to.replace('\\', "/"));
    let dst = if p.is_absolute() {
        p
    } else {
        match host_handle(vm) {
            Some(h) => h.borrow().storage.base_dir.join(p),
            None => p,
        }
    };
    let ok = copy_path(&src, &dst);
    if ok {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().storage.clear_caches();
        }
    }
    Ok(Value::bool(ok))
}

fn st_is_existent_storage_no_normalize(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let p = PathBuf::from(name.replace('\\', "/"));
    let p = if p.is_absolute() {
        p
    } else {
        match host_handle(vm) {
            Some(h) => h.borrow().storage.base_dir.join(p),
            None => p,
        }
    };
    Ok(Value::bool(p.exists()))
}

fn st_get_display_name(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let Some(p) = local_path(vm, &name) else {
        return Ok(Value::string(String::new()));
    };
    if !p.is_file() {
        return Ok(Value::string(String::new()));
    }
    let s = p.to_string_lossy().replace('\\', "/");
    let base = s.rsplit('/').next().unwrap_or("").to_string();
    Ok(Value::string(base))
}

fn st_get_md5_hash_string(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let name = arg_str(args, 0);
    let bytes = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let hb = h.borrow();
        let placed = hb.storage.get_placed_path(&name);
        if placed.is_empty() {
            None
        } else {
            hb.storage.read(&placed).or_else(|| hb.storage.read(&name))
        }
    };
    let bytes = bytes.ok_or_else(|| TjsThrow::error(format!("cannot open : {}", name)))?;
    let digest = md5(&bytes);
    let mut s = String::with_capacity(32);
    for b in digest {
        s.push_str(&format!("{:02x}", b));
    }
    Ok(Value::string(s))
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn st_search_path(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(bad_params());
    }
    let filename = arg_str(args, 0);
    let search_path = if args.len() >= 2 && !args[1].is_void() {
        arg_str(args, 1)
    } else {
        std::env::var("PATH").unwrap_or_default()
    };
    let delim = if cfg!(windows) { ';' } else { ':' };
    let mut found: Option<String> = None;
    for dir in search_path.split(delim) {
        if dir.is_empty() {
            continue;
        }
        let full = Path::new(dir).join(&filename);
        if full.is_file() {
            let full_s = full.to_string_lossy().replace('\\', "/");
            found = Some(normalize_storage_name(vm, &full_s));
            break;
        }
    }
    match found {
        Some(s) => Ok(Value::string(s)),
        None => Ok(Value::Void),
    }
}

fn st_get_current_path(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let mut p = std::env::current_dir()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    if !p.ends_with('/') {
        p.push('/');
    }
    Ok(Value::string(p))
}

fn st_set_current_path(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}

fn st_get_temporary_name(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    static NUM: AtomicU64 = AtomicU64::new(0);
    let base = host_handle(vm)
        .map(|h| h.borrow().storage.base_dir_str.clone())
        .unwrap_or_default();
    let n = NUM.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let x = now ^ (n.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let random = format!("{:012x}", x & 0xffff_ffff_ffff);
    let name = format!("krkr_{}_{}_{}", random, n, std::process::id());
    Ok(Value::string(format!("{}{}", base, name)))
}

fn len_lt(args: &[Value], n: usize) -> bool {
    args.len() <= n
}

const fn smethod(name: &'static str, func: tjs2::NativeMethodFn) -> NativeMemberDef {
    NativeMemberDef {
        name,
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(func),
    }
}

static STORAGES_MEMBERS: &[NativeMemberDef] = &[
    smethod("clearStorageCaches", st_clear_storage_caches),
    smethod("fstat", st_fstat),
    smethod("getTime", st_get_time),
    smethod("setTime", st_set_time),
    smethod("getLastModifiedFileTime", st_get_last_modified),
    smethod("setLastModifiedFileTime", st_set_last_modified),
    smethod("exportFile", st_export_file),
    smethod("truncateFile", st_truncate_file),
    smethod("dirlist", st_dirlist),
    smethod("dirlistEx", st_dirlist_ex),
    smethod("dirtree", st_dirtree),
    smethod("removeDirectory", st_remove_directory),
    smethod("createDirectory", st_create_directory),
    smethod("createDirectoryNoNormalize", st_create_directory_no_normalize),
    smethod("changeDirectory", st_change_directory),
    smethod("setFileAttributes", st_set_file_attributes),
    smethod("resetFileAttributes", st_reset_file_attributes),
    smethod("getFileAttributes", st_get_file_attributes),
    smethod("selectDirectory", st_select_directory),
    smethod("isExistentDirectory", st_is_existent_directory),
    smethod("copyFile", st_copy_file),
    smethod("copyFileNoNormalize", st_copy_file_no_normalize),
    smethod(
        "isExistentStorageNoSearchNoNormalize",
        st_is_existent_storage_no_normalize,
    ),
    smethod("getDisplayName", st_get_display_name),
    smethod("getMD5HashString", st_get_md5_hash_string),
    smethod("searchPath", st_search_path),
    smethod("getTemporaryName", st_get_temporary_name),
    NativeMemberDef {
        name: "currentPath",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Property {
            get: Some(st_get_current_path),
            set: Some(st_set_current_path),
        },
    },
];

native_class! {
    class TemporaryFilesImpl: TEMPORARY_FILES_CLASS {
        name: "TemporaryFiles";
        state: ();
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
        }
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Storages", STORAGES_MEMBERS)?;
    ctx.register_native_class(&TEMPORARY_FILES_CLASS)?;
    ctx.register_global("FILE_ATTRIBUTE_READONLY", Value::Integer(0x0001))?;
    ctx.register_global("FILE_ATTRIBUTE_HIDDEN", Value::Integer(0x0002))?;
    ctx.register_global("FILE_ATTRIBUTE_SYSTEM", Value::Integer(0x0004))?;
    ctx.register_global("FILE_ATTRIBUTE_DIRECTORY", Value::Integer(0x0010))?;
    ctx.register_global("FILE_ATTRIBUTE_ARCHIVE", Value::Integer(0x0020))?;
    ctx.register_global("FILE_ATTRIBUTE_NORMAL", Value::Integer(0x0080))?;
    ctx.register_global("FILE_ATTRIBUTE_TEMPORARY", Value::Integer(0x0100))?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "fstat.dll",
    register,
    unregister: None,
};
