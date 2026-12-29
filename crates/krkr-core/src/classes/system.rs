//! System, Debug, Storages, Scripts, Plugins, Clipboard and Pad classes.

use std::io::Write as IoWrite;
use std::sync::atomic::{AtomicU64, Ordering};
use crate::util::unix_now;

use tjs2::{native_class, ObjId, ObjectData, TjsThrow, Value, Vm};

use crate::classes::image_ops;
use crate::classes::layer_methods::read_image_storage;
use crate::main::host::{arg, arg_bool, arg_f64, arg_i64, arg_str, host_handle};

fn log_line(prefix: &str, text: &str) {
    crate::util::log_line(&format!("{}{}", prefix, text));
}

fn time_hms() -> String {
    let secs = unix_now().as_secs();
    let s = secs % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn write_log_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    // Original writes UTF-16LE wide text plus a raw newline byte.
    let mut bytes = Vec::new();
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes.push(b'\n');
    f.write_all(&bytes)
}

fn trace_log_path(vm: &Vm) -> Option<std::path::PathBuf> {
    let h = host_handle(vm)?;
    let hb = h.borrow();
    let loc = hb.log_location.trim().to_string();
    if loc.is_empty() {
        return None;
    }
    let path = if loc.len() >= 2 && loc.as_bytes()[1] == b':' {
        std::path::PathBuf::from(loc)
    } else {
        let rel = hb.storage.normalize_name(&loc);
        hb.storage.base_dir.join(rel)
    };
    Some(path.join("krkr.console.log"))
}

fn dbg_add_log(vm: &mut Vm, line: &str, important: bool) -> Result<(), TjsThrow> {
    let stamp = time_hms();
    let formatted = format!("{} {}", stamp, line);
    let (handlers, logging, path) = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let mut hb = h.borrow_mut();
        hb.log_lines.push(formatted.clone());
        while hb.log_lines.len() >= 2048 + 100 {
            hb.log_lines.drain(0..100);
        }
        if important {
            hb.important_logs
                .push_str(&format!("{} ! {}\n", stamp, line));
        }
        let handlers = hb.log_handlers.clone();
        let logging = hb.logging_to_file;
        let path = hb.log_file_path.clone();
        (handlers, logging, path)
    };
    log_line("", &formatted);
    // Deliver to logging handlers (closure called with the formatted line).
    let mut failed = Vec::new();
    for (i, handler) in handlers.iter().enumerate() {
        match vm.call_value(handler.clone(), None, vec![Value::string(formatted.clone())]) {
            Ok(_) => {}
            Err(_) => failed.push(i),
        }
    }
    if !failed.is_empty() {
        if let Some(h) = host_handle(vm) {
            let mut hb = h.borrow_mut();
            let mut idx = 0usize;
            hb.log_handlers.retain(|_| {
                let keep = !failed.contains(&idx);
                idx += 1;
                keep
            });
        }
    }
    if logging {
        if let Some(p) = path {
            let _ = write_log_file(&p, &formatted);
        }
    }
    Ok(())
}

fn dbg_start_log_to_file(vm: &mut Vm, clear: bool) -> Result<(), TjsThrow> {
    let (already, path) = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let hb = h.borrow();
        (hb.logging_to_file, trace_log_path(vm))
    };
    if already {
        return Ok(());
    }
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if clear {
        let _ = std::fs::write(&path, b"");
    }
    let (important, last_lines) = {
        let h = host_handle(vm).unwrap();
        let hb = h.borrow();
        let n = hb.log_lines.len();
        let start = n.saturating_sub(100);
        (hb.important_logs.clone(), hb.log_lines[start..].join("\n"))
    };
    let _ = write_log_file(&path, &important);
    let _ = write_log_file(
        &path,
        "\n------------------------------------------------------------------------------\n",
    );
    if !last_lines.is_empty() {
        let _ = write_log_file(&path, &last_lines);
    }
    let stamp = time_hms();
    let _ = write_log_file(
        &path,
        &format!(
            "Logging to {} started on {}",
            path.to_string_lossy().replace('\\', "/"),
            stamp
        ),
    );
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.logging_to_file = true;
        hb.log_file_path = Some(path);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// System
// ---------------------------------------------------------------------------

fn sys_get_tick_count(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let t = h.borrow().tick_ms();
    Ok(Value::Integer(t))
}

fn sys_get_key_state(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let key = arg_i64(args, 0);
    let getcurrent = args.get(1).map(tjs2::ops::truthy).unwrap_or(true);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let down = if getcurrent {
        h.borrow().key_state.get(&key).copied().unwrap_or(false)
    } else {
        h.borrow_mut().key_async_pressed.remove(&key)
    };
    Ok(Value::Integer(if down { 1 } else { 0 }))
}

fn sys_add_continuous_handler(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let f = arg(args, 0);
    if !f.is_void() {
        let mut hb = h.borrow_mut();
        hb.continuous.retain(|x| !same_value(x, &f));
        hb.continuous.push(f);
    }
    Ok(Value::Void)
}

fn sys_remove_continuous_handler(
    vm: &mut Vm,
    _this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let f = arg(args, 0);
    h.borrow_mut().continuous.retain(|x| !same_value(x, &f));
    Ok(Value::Void)
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        _ => false,
    }
}

static UUID_SEQ: AtomicU64 = AtomicU64::new(1);

fn sys_create_uuid(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let nanos = unix_now().as_nanos() as u64;
    let seq = UUID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut x = nanos ^ (seq << 32) ^ (seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut next = || -> u64 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let a = next();
    let b = next();
    let mut uuid = [0u8; 16];
    uuid[..8].copy_from_slice(&a.to_le_bytes());
    uuid[8..].copy_from_slice(&b.to_le_bytes());
    uuid[6] = (uuid[6] & 0x0f) | 0x40;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    let s = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5], uuid[6], uuid[7],
        uuid[8], uuid[9], uuid[10], uuid[11], uuid[12], uuid[13], uuid[14], uuid[15]
    );
    Ok(Value::string(s))
}

fn sys_create_app_lock(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let key = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mut hb = h.borrow_mut();
    hb.app_locks.insert(key);
    Ok(Value::Integer(1))
}

fn sys_exit(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let code = arg_i64(args, 0) as i32;
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        // Reference tTJSNI_System::exit: ignored until startup succeeds.
        if !hb.startup_success {
            return Ok(Value::Void);
        }
        hb.exit_code = code;
        hb.exit_requested = true;
        hb.close_requested = true;
    }
    Ok(Value::Void)
}

fn sys_terminate(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let code = arg_i64(args, 0) as i32;
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        if !hb.startup_success {
            return Ok(Value::Void);
        }
        hb.exit_code = code;
    }
    crate::classes::window::initiate_termination(vm);
    Ok(Value::Void)
}

fn sys_input_string(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let caption = arg_str(args, 0);
    let prompt = arg_str(args, 1);
    let initial = arg_str(args, 2);
    // Host-provided input box: returns the edited text when accepted
    // ("OK"), or void when cancelled / closed. Without a host UI (headless
    // runs) the dialog is treated as cancelled.
    if let Some((ui, ctx)) = crate::main::host_ui::active_host_ui(vm) {
        return match ui.input_box(&ctx, &caption, &prompt, &initial) {
            Some(s) => Ok(Value::string(s)),
            None => Ok(Value::Void),
        };
    }
    Ok(Value::Void)
}

fn sys_get_argument(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let found = h.borrow().args.get(&name).cloned();
    match found {
        Some(v) => Ok(Value::string(v)),
        None => Ok(Value::Void),
    }
}

fn sys_set_argument(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let val = arg_str(args, 1);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().args.insert(name, val);
    Ok(Value::Void)
}

fn sys_inform(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let text = arg_str(args, 0);
    let caption = if args.len() >= 2 && !args[1].is_void() {
        arg_str(args, 1)
    } else {
        "Information".to_string()
    };
    dbg_add_log(vm, &format!("[inform:{}] {}", caption, text), true)?;
    let with_buttons = args.len() >= 3 && !args[2].is_void();
    let mut labels: Vec<String> = Vec::new();
    if with_buttons {
        match &args[2] {
            Value::Object(id) => {
                let id = *id;
                if let Some(items) = vm.array_items(id) {
                    for it in items {
                        labels.push(tjs2::ops::to_string(&it));
                    }
                } else {
                    // Dictionary-like button vector: read index properties
                    // until the first void entry.
                    let mut n = 0i64;
                    loop {
                        let v = vm
                            .get_prop_value(&Value::Object(id), &n.to_string())
                            .unwrap_or(Value::Void);
                        if v.is_void() || n > 64 {
                            break;
                        }
                        labels.push(tjs2::ops::to_string(&v));
                        n += 1;
                    }
                }
            }
            _ => {
                // Numeric form: 1 = OK, 2 = OK + Cancel.
                let n = arg_i64(args, 2);
                if n >= 1 {
                    labels.push("OK".to_string());
                }
                if n >= 2 {
                    labels.push("Cancel".to_string());
                }
            }
        }
    }
    if let Some((ui, ctx)) = crate::main::host_ui::active_host_ui(vm) {
        let buttons = if labels.is_empty() {
            vec!["OK".to_string()]
        } else {
            labels.clone()
        };
        let idx = ui.message_box(&ctx, &caption, &text, &buttons);
        if with_buttons {
            let max = buttons.len().saturating_sub(1) as i64;
            return Ok(Value::Integer(idx.clamp(0, max)));
        }
        return Ok(Value::Void);
    }
    if with_buttons {
        // Headless / no host UI: report the first button as selected.
        return Ok(Value::Integer(0));
    }
    Ok(Value::Void)
}

fn sys_shell_execute(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let target = arg_str(args, 0);
    let param = if args.len() >= 2 && !args[1].is_void() {
        arg_str(args, 1)
    } else {
        String::new()
    };
    let mut cmd = std::process::Command::new("cmd");
    cmd.arg("/C").arg("start").arg("");
    cmd.arg(&target);
    if !param.is_empty() {
        for p in param.split_whitespace() {
            cmd.arg(p);
        }
    }
    let ok = cmd.spawn().is_ok();
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn sys_system(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    Ok(Value::Integer(0))
}

fn sys_read_reg_value(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let _ = vm;
    Ok(Value::Void)
}

fn sys_to_actual_color(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let color = arg_i64(args, 0) as u32;
    let actual = image_ops::actual_color(color);
    Ok(Value::Integer(actual as i64))
}

fn sys_clear_graphic_cache(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

fn sys_touch_images(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let Some(arr) = args[0].as_object() else {
        return Ok(Value::Void);
    };
    let mut idx = 0i64;
    loop {
        if idx > 4096 {
            break;
        }
        let v = vm
            .get_prop_value(&Value::Object(arr), &idx.to_string())
            .unwrap_or(Value::Void);
        if v.is_void() {
            break;
        }
        let name = tjs2::ops::to_string(&v);
        if let Some(data) = read_image_storage(vm, &name) {
            if let Some(h) = host_handle(vm) {
                let _ = h.borrow().storage.decode_image_bytes(&data);
            }
        }
        idx += 1;
    }
    Ok(Value::Void)
}

fn sys_assign_message(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let id = arg_str(args, 0);
    let msg = arg_str(args, 1);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().messages.insert(id, msg);
    Ok(Value::Integer(1))
}

fn sys_do_compact(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn sys_dump_heap(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn sys_nullpo(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Err(TjsThrow::error("nullpo"))
}
fn sys_show_version(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn sys_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn sys_get_base_path(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().storage.base_dir_str.clone();
    Ok(Value::string(s))
}
fn sys_get_data_path(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().storage.save_dir_str.clone();
    Ok(Value::string(s))
}
fn sys_get_exe_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().storage.project_data_str.clone();
    Ok(Value::string(s))
}
fn sys_get_title(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().title.clone();
    Ok(Value::string(s))
}
fn sys_set_title(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = tjs2::ops::to_string(&val);
    let win = {
        let mut hb = h.borrow_mut();
        hb.title = s.clone();
        hb.need_render = true;
        hb.main_window
    };
    if let Some(w) = win {
        if let Ok(ws) = vm.native_state_mut::<crate::classes::window::WindowState>(w) {
            ws.caption = s;
        }
    }
    Ok(())
}
fn sys_get_version_string(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().version_string.clone();
    Ok(Value::string(s))
}
fn sys_get_version_info(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().version_information.clone();
    Ok(Value::string(s))
}
fn sys_get_os_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().os_name.clone();
    Ok(Value::string(s))
}
fn sys_get_platform_name(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().platform_name.clone();
    Ok(Value::string(s))
}
fn sys_get_screen_w(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().screen_width;
    Ok(Value::Integer(v))
}
fn sys_get_screen_h(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().screen_height;
    Ok(Value::Integer(v))
}
fn sys_get_desktop_w(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().desktop_width;
    Ok(Value::Integer(v))
}
fn sys_get_desktop_h(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().desktop_height;
    Ok(Value::Integer(v))
}
fn sys_get_desktop_left(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().desktop_left;
    Ok(Value::Integer(v))
}
fn sys_get_desktop_top(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().desktop_top;
    Ok(Value::Integer(v))
}
fn sys_get_event_disabled(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().event_disabled;
    Ok(Value::bool(v))
}
fn sys_set_event_disabled(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().event_disabled = tjs2::ops::truthy(&val);
    Ok(())
}
fn sys_get_exception_handler(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().exception_handler.clone();
    Ok(v)
}
fn sys_set_exception_handler(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().exception_handler = val;
    Ok(())
}
fn sys_get_cache_limit(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().graphics_cache_limit;
    Ok(Value::Integer(v))
}
fn sys_set_cache_limit(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().graphics_cache_limit = tjs2::ops::to_integer(&val).max(0);
    Ok(())
}
fn sys_get_exit_on_window_close(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().exit_on_window_close;
    Ok(Value::bool(v))
}
fn sys_set_exit_on_window_close(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().exit_on_window_close = tjs2::ops::truthy(&val);
    Ok(())
}
fn sys_get_draw_thread_num(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().draw_thread_num;
    Ok(Value::Integer(v))
}
fn sys_set_draw_thread_num(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().draw_thread_num = tjs2::ops::to_integer(&val);
    Ok(())
}
fn sys_get_processor_num(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().processor_num;
    Ok(Value::Integer(v))
}
fn sys_get_exit_on_no_window(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().exit_on_no_window_startup;
    Ok(Value::bool(v))
}
fn sys_set_exit_on_no_window(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().exit_on_no_window_startup = tjs2::ops::truthy(&val);
    Ok(())
}
fn sys_const64(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(64))
}
fn sys_const32(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(32))
}
/// `TVPGetSupportTouchDevice`: the reference reports mouse + mouse wheel only
/// (`tdMouse | tdMouseWheel` = 0x300) on desktop builds.
fn sys_get_touch_device(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0x100 | 0x200))
}

native_class! {
    class SystemImpl: SYSTEM_CLASS {
        name: "System";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "getTickCount" => sys_get_tick_count),
            (static method "getKeyState" => sys_get_key_state),
            (static method "addContinuousHandler" => sys_add_continuous_handler),
            (static method "removeContinuousHandler" => sys_remove_continuous_handler),
            (static method "createUUID" => sys_create_uuid),
            (static method "createAppLock" => sys_create_app_lock),
            (static method "exit" => sys_exit),
            (static method "terminate" => sys_terminate),
            (static method "getArgument" => sys_get_argument),
            (static method "setArgument" => sys_set_argument),
            (static method "inform" => sys_inform),
            (static method "shellExecute" => sys_shell_execute),
            (static method "system" => sys_system),
            (static method "readRegValue" => sys_read_reg_value),
            (static method "inputString" => sys_input_string),
            (static method "toActualColor" => sys_to_actual_color),
            (static method "clearGraphicCache" => sys_clear_graphic_cache),
            (static method "touchImages" => sys_touch_images),
            (static method "assignMessage" => sys_assign_message),
            (static method "doCompact" => sys_do_compact),
            (static method "dumpHeap" => sys_dump_heap),
            (static method "nullpo" => sys_nullpo),
            (static method "showVersion" => sys_show_version),
            (static getter "exePath" => sys_get_base_path),
            (static getter "dataPath" => sys_get_data_path),
            (static getter "personalPath" => sys_get_base_path),
            (static getter "appDataPath" => sys_get_base_path),
            (static getter "savedGamesPath" => sys_get_base_path),
            (static getter "exeName" => sys_get_exe_name),
            (static getter "title" => sys_get_title),
            (static setter "title" => sys_set_title),
            (static getter "versionString" => sys_get_version_string),
            (static getter "versionInformation" => sys_get_version_info),
            (static getter "osName" => sys_get_os_name),
            (static getter "platformName" => sys_get_platform_name),
            (static getter "screenWidth" => sys_get_screen_w),
            (static getter "screenHeight" => sys_get_screen_h),
            (static getter "desktopWidth" => sys_get_desktop_w),
            (static getter "desktopHeight" => sys_get_desktop_h),
            (static getter "desktopLeft" => sys_get_desktop_left),
            (static getter "desktopTop" => sys_get_desktop_top),
            (static getter "eventDisabled" => sys_get_event_disabled),
            (static setter "eventDisabled" => sys_set_event_disabled),
            (getter "exceptionHandler" => sys_get_exception_handler),
            (setter "exceptionHandler" => sys_set_exception_handler),
            (static getter "graphicCacheLimit" => sys_get_cache_limit),
            (static setter "graphicCacheLimit" => sys_set_cache_limit),
            (static getter "exitOnWindowClose" => sys_get_exit_on_window_close),
            (static setter "exitOnWindowClose" => sys_set_exit_on_window_close),
            (static getter "drawThreadNum" => sys_get_draw_thread_num),
            (static setter "drawThreadNum" => sys_set_draw_thread_num),
            (static getter "processorNum" => sys_get_processor_num),
            (static getter "exeBits" => sys_const32),
            (static getter "osBits" => sys_const64),
            (static getter "exitOnNoWindowStartup" => sys_get_exit_on_no_window),
            (static setter "exitOnNoWindowStartup" => sys_set_exit_on_no_window),
            (static getter "touchDevice" => sys_get_touch_device),
        }
    }
}

// ---------------------------------------------------------------------------
// Debug
// ---------------------------------------------------------------------------

fn joined_args(args: &[Value]) -> String {
    args.iter()
        .map(tjs2::ops::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn dbg_message(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let text = joined_args(args);
    dbg_add_log(vm, &text, false)?;
    Ok(Value::Void)
}

fn dbg_notice(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let text = joined_args(args);
    dbg_add_log(vm, &text, true)?;
    Ok(Value::Void)
}

fn dbg_start_log(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let clear = arg_bool(args, 0);
    dbg_start_log_to_file(vm, clear)?;
    Ok(Value::Void)
}

fn dbg_log_as_error(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (auto, clear) = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let hb = h.borrow();
        (hb.log_to_file_on_error, hb.clear_log_file_on_error)
    };
    if auto {
        dbg_start_log_to_file(vm, clear)?;
    }
    Ok(Value::Void)
}

fn dbg_add_handler(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let f = arg(args, 0);
    if !f.is_void() {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let mut hb = h.borrow_mut();
        if !hb.log_handlers.iter().any(|x| same_value(x, &f)) {
            hb.log_handlers.push(f);
        }
    }
    Ok(Value::Void)
}

fn dbg_remove_handler(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let f = arg(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().log_handlers.retain(|x| !same_value(x, &f));
    Ok(Value::Void)
}

fn dbg_get_last_log(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let lines = if args.is_empty() {
        2048 + 100
    } else {
        arg_i64(args, 0).max(0) as usize
    };
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let hb = h.borrow();
    let n = hb.log_lines.len();
    let start = n.saturating_sub(lines);
    let content = if start < n {
        let mut s = hb.log_lines[start..].join("\n");
        s.push('\n');
        s
    } else {
        String::new()
    };
    Ok(Value::string(content))
}

fn dbg_get_console(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_classes.get("Console") {
        Some(&id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}
fn dbg_get_controller(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_classes.get("Controller") {
        Some(&id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}
fn dbg_get_log_location(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().log_location.clone();
    Ok(Value::string(v))
}
fn dbg_set_log_location(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let (norm, accessible) = {
        let hb = h.borrow();
        let norm = hb.storage.normalize_name(&s);
        let accessible = if s.is_empty() {
            false
        } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
            std::path::Path::new(&s).is_dir() || std::path::Path::new(&s).parent().is_some()
        } else {
            true
        };
        (norm, accessible)
    };
    let mut hb = h.borrow_mut();
    if accessible {
        hb.log_location = norm;
    } else {
        hb.log_location.clear();
    }
    hb.log_file_path = None;
    Ok(())
}
fn dbg_get_log_to_file_on_error(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().log_to_file_on_error;
    Ok(Value::bool(v))
}
fn dbg_set_log_to_file_on_error(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().log_to_file_on_error = tjs2::ops::truthy(&val);
    Ok(())
}
fn dbg_get_clear_log_on_error(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().clear_log_file_on_error;
    Ok(Value::bool(v))
}
fn dbg_set_clear_log_on_error(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().clear_log_file_on_error = tjs2::ops::truthy(&val);
    Ok(())
}

native_class! {
    class DebugImpl: DEBUG_CLASS {
        name: "Debug";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "message" => dbg_message),
            (static method "notice" => dbg_notice),
            (static method "logAsError" => dbg_log_as_error),
            (static method "startLogToFile" => dbg_start_log),
            (static method "addLoggingHandler" => dbg_add_handler),
            (static method "removeLoggingHandler" => dbg_remove_handler),
            (static method "getLastLog" => dbg_get_last_log),
            (static getter "console" => dbg_get_console),
            (static getter "controller" => dbg_get_controller),
            (static getter "logLocation" => dbg_get_log_location),
            (static setter "logLocation" => dbg_set_log_location),
            (static getter "logToFileOnError" => dbg_get_log_to_file_on_error),
            (static setter "logToFileOnError" => dbg_set_log_to_file_on_error),
            (static getter "clearLogFileOnError" => dbg_get_clear_log_on_error),
            (static setter "clearLogFileOnError" => dbg_set_clear_log_on_error),
        }
    }
}

// Controller / Console: exposed through Debug.controller / Debug.console.
// Both only carry a dummy `visible` property (the native debug console and
// controller windows do not exist in this runtime).
fn dbg_ctl_get_visible(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn dbg_ctl_set_visible(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn dbg_console_get_visible(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}
fn dbg_console_set_visible(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn dbg_nc_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class ControllerImpl: CONTROLLER_CLASS {
        name: "Controller";
        state: ();
        construct: dbg_nc_construct;
        members: {
            (method "finalize" => sys_noop),
            (static getter "visible" => dbg_ctl_get_visible),
            (static setter "visible" => dbg_ctl_set_visible),
        }
    }
}

native_class! {
    class ConsoleImpl: CONSOLE_CLASS {
        name: "Console";
        state: ();
        construct: dbg_nc_construct;
        members: {
            (method "finalize" => sys_noop),
            (static getter "visible" => dbg_console_get_visible),
            (static setter "visible" => dbg_console_set_visible),
        }
    }
}

// ---------------------------------------------------------------------------
// Storages
// ---------------------------------------------------------------------------

fn st_add_auto_path(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let path = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mut hb = h.borrow_mut();
    // Avoid holding the host borrow while mutating storage (which may load archives).
    let storage = &mut hb.storage;
    storage.add_auto_path(&path);
    Ok(Value::Void)
}

fn st_remove_auto_path(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let path = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().storage.remove_auto_path(&path);
    Ok(Value::Void)
}

fn st_is_existent_storage(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let exists = crate::main::plugin::storage_exists_vm(vm, &name);
    Ok(Value::Integer(if exists { 1 } else { 0 }))
}

fn st_get_full_path(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let hb = h.borrow();
    let norm = hb.storage.normalize_name(&name);
    let s = if norm.len() >= 2 && norm.as_bytes()[1] == b':' {
        norm
    } else {
        format!("{}{}", hb.storage.base_dir_str, norm)
    };
    Ok(Value::string(s))
}

fn st_get_placed_path(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let s = crate::main::plugin::storage_placed_path_vm(vm, &name);
    Ok(Value::string(s))
}

fn st_get_local_name(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let path = arg_str(args, 0);
    let norm = match host_handle(vm) {
        Some(h) => h.borrow().storage.normalize_name(&path),
        None => path,
    };
    Ok(Value::string(StorageManager::get_local_name(&norm)))
}

use crate::filesystem::storage::StorageManager;

fn st_extract_storage_name(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let s = arg_str(args, 0);
    Ok(Value::string(StorageManager::extract_storage_name(&s)))
}

fn st_extract_storage_path(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let s = arg_str(args, 0);
    Ok(Value::string(StorageManager::extract_storage_path(&s)))
}

fn st_extract_file_name(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let s = arg_str(args, 0);
    Ok(Value::string(StorageManager::get_local_name(&s)))
}

fn st_extract_storage_ext(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let s = arg_str(args, 0);
    Ok(Value::string(StorageManager::extract_storage_ext(&s)))
}

fn st_chop_storage_ext(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let s = arg_str(args, 0);
    Ok(Value::string(StorageManager::chop_storage_ext(&s)))
}

fn st_is_existent_plugin(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    Ok(Value::Integer(if crate::main::plugin::is_plugin_available(&name) {
        1
    } else {
        0
    }))
}

fn st_select_file(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    Ok(Value::Integer(0))
}

fn st_delete_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let ok = h.borrow().storage.delete_local(&name);
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn st_copy_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let from = arg_str(args, 0);
    let to = arg_str(args, 1);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let ok = h.borrow().storage.copy_local(&from, &to);
    Ok(Value::bool(ok))
}

fn st_move_file(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let from = arg_str(args, 0);
    let to = arg_str(args, 1);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let ok = h.borrow().storage.move_local(&from, &to);
    Ok(Value::Integer(if ok { 1 } else { 0 }))
}

fn st_clear_archive_cache(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn st_set_text_encoding(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    if let Value::String(s) = &args[0] {
        let host = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        host.borrow_mut().storage.set_text_encoding(s);
    }
    Ok(Value::Void)
}

fn st_search_cd(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    Ok(Value::string(""))
}

native_class! {
    class StoragesImpl: STORAGES_CLASS {
        name: "Storages";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "addAutoPath" => st_add_auto_path),
            (static method "removeAutoPath" => st_remove_auto_path),
            (static method "isExistentStorage" => st_is_existent_storage),
            (static method "isExistentPlugin" => st_is_existent_plugin),
            (static method "getFullPath" => st_get_full_path),
            (static method "getPlacedPath" => st_get_placed_path),
            (static method "getLocalName" => st_get_local_name),
            (static method "extractStorageName" => st_extract_storage_name),
            (static method "extractStoragePath" => st_extract_storage_path),
            (static method "extractFileName" => st_extract_file_name),
            (static method "extractStorageExt" => st_extract_storage_ext),
            (static method "chopStorageExt" => st_chop_storage_ext),
            (static method "selectFile" => st_select_file),
            (static method "setTextEncoding" => st_set_text_encoding),
            (static method "deleteFile" => st_delete_file),
            (static method "copyFile" => st_copy_file),
            (static method "moveFile" => st_move_file),
            (static method "clearArchiveCache" => st_clear_archive_cache),
            (static method "searchCD" => st_search_cd),
        }
    }
}

// ---------------------------------------------------------------------------
// Scripts
// ---------------------------------------------------------------------------

fn as_script_exception(vm: &mut Vm, mut e: TjsThrow) -> TjsThrow {
    if matches!(e.value(), Value::Object(_)) {
        return e;
    }
    let msg = e.message();
    let trace = e.trace_string();
    let exc = tjs2::new_exception(vm, &msg, &trace);
    let mut out = TjsThrow::from_value(exc);
    let tr = e.take_trace();
    out.set_trace(tr);
    out
}

fn scripts_read_text(vm: &mut Vm, name: &str, mode: &str) -> Result<String, TjsThrow> {
    let found = crate::main::plugin::storage_read_text_vm(vm, name, mode);
    found.ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))
}

enum ScriptStorageData {
    Bytecode(Vec<u8>),
    Binary(Vec<u8>),
    Text(String),
}

fn scripts_read_script(vm: &mut Vm, name: &str, mode: &str) -> Result<ScriptStorageData, TjsThrow> {
    let found = crate::main::plugin::storage_read_bin_vm(vm, name, mode);
    let Some(bytes) = found else {
        return Err(TjsThrow::error(format!("storage '{}' was not found", name)));
    };
    if tjs2::legacy::is_tjs2_bytecode(&bytes) {
        Ok(ScriptStorageData::Bytecode(bytes))
    } else if tjs2::is_binary_serialized(&bytes) {
        Ok(ScriptStorageData::Binary(bytes))
    } else {
        let text = host_handle(vm)
            .map(|h| {
                let t = h.borrow().storage.decode_text_bytes(&bytes);
                t
            })
            .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
        Ok(ScriptStorageData::Text(text))
    }
}

fn scripts_exec_storage(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let mode = arg_str(args, 1);
    let ctx = args.get(2).and_then(|v| v.as_object());
    let data = match scripts_read_script(vm, &name, &mode) {
        Ok(t) => t,
        Err(e) => return Err(as_script_exception(vm, e)),
    };
    let r = match data {
        ScriptStorageData::Bytecode(bytes) => vm.eval_bytecode_with_this(&name, &bytes, ctx),
        ScriptStorageData::Binary(bytes) => tjs2::load_binary_value(vm, &bytes),
        ScriptStorageData::Text(text) => vm.eval_source_with_this(&text, ctx),
    };
    match r {
        Ok(_) => Ok(Value::Void),
        Err(e) => Err(as_script_exception(vm, e)),
    }
}

fn scripts_eval_storage(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let result_needed = !vm.native_result_discarded();
    let name = arg_str(args, 0);
    let mode = arg_str(args, 1);
    let ctx = args.get(2).and_then(|v| v.as_object());
    let data = match scripts_read_script(vm, &name, &mode) {
        Ok(t) => t,
        Err(e) => return Err(as_script_exception(vm, e)),
    };
    let r = match data {
        ScriptStorageData::Bytecode(bytes) => vm.eval_bytecode_with_this(&name, &bytes, ctx),
        ScriptStorageData::Binary(bytes) => tjs2::load_binary_value(vm, &bytes),
        ScriptStorageData::Text(text) => {
            vm.eval_expression_with_this_mode(&text, ctx, result_needed)
        }
    };
    match r {
        Ok(v) => Ok(if result_needed { v } else { Value::Void }),
        Err(e) => Err(as_script_exception(vm, e)),
    }
}

fn scripts_compile_storage(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let output = arg_str(args, 1);
    let is_expression = arg_bool(args, 4);
    let text = scripts_read_text(vm, &name, "")?;
    let is_result = arg_bool(args, 2);
    // Compile to validate the script (bytecode is not serialised; the source
    // is stored so that the output storage exists).
    if is_expression {
        vm.compile_expression_source(&text, is_result)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
    } else {
        vm.compile_source(&text)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
    }
    let source = if is_expression {
        format!("{};", text)
    } else {
        text
    };
    crate::main::plugin::storage_write_vm(vm, &output, source.as_bytes())
        .map_err(TjsThrow::error)?;
    Ok(Value::Void)
}

fn scripts_exec(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let code = arg_str(args, 0);
    let ctx = args.get(3).and_then(|v| v.as_object());
    match vm.eval_source_with_this(&code, ctx) {
        Ok(_) => Ok(Value::Void),
        Err(e) => Err(as_script_exception(vm, e)),
    }
}

fn scripts_eval(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let result_needed = !vm.native_result_discarded();
    let code = arg_str(args, 0);
    let ctx = args.get(3).and_then(|v| v.as_object());
    match vm.eval_expression_with_this_mode(&code, ctx, result_needed) {
        Ok(v) => Ok(v),
        Err(e) => Err(as_script_exception(vm, e)),
    }
}

fn scripts_dump(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (funcs, classes) = (vm.program.functions.len(), vm.program.classes.len());
    println!(
        "TJS2 script engine dump: {} functions, {} classes, {} objects",
        funcs,
        classes,
        vm.arena.len()
    );
    Ok(Value::Void)
}

fn scripts_trace_string(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let limit = arg_i64(args, 0);
    Ok(Value::string(vm.get_trace_string(limit)))
}

fn scripts_set_call_missing(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    if let Some(id) = args[0].as_object() {
        vm.enable_call_missing(id);
    }
    Ok(Value::Void)
}

fn collect_class_names(vm: &Vm, id: ObjId, out: &mut Vec<String>, depth: usize) {
    if depth > 32 {
        return;
    }
    if let Some(o) = vm.arena.get(id) {
        if !o.class_names.is_empty() {
            for name in &o.class_names {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
        } else {
            // Stack-compiled classes / native components still need to be
            // walked when ClassInstanceInfo names were not recorded.
            match &o.data {
                ObjectData::Class(cd) => {
                    if !out.iter().any(|n| n == &cd.name) {
                        out.push(cd.name.clone());
                    }
                    for b in &cd.bases {
                        collect_class_names(vm, *b, out, depth + 1);
                    }
                }
                ObjectData::Native(store) => {
                    for c in store.components.iter().rev() {
                        if !out.iter().any(|n| n == c.class.name) {
                            out.push(c.class.name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(meta) = o.meta {
            collect_class_names(vm, meta, out, depth + 1);
        }
    }
}

fn scripts_get_class_names(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let Some(id) = args[0].as_object() else {
        return Err(TjsThrow::error("invalid parameter"));
    };
    let mut names = Vec::new();
    collect_class_names(vm, id, &mut names, 0);
    let items: Vec<Value> = names.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

fn scripts_get_text_encoding(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let s = h.borrow().storage.text_encoding();
    Ok(Value::string(s))
}
fn scripts_set_text_encoding(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let s = tjs2::ops::to_string(&val);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().storage.set_text_encoding(&s);
    Ok(())
}

fn scripts_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

native_class! {
    class ScriptsImpl: SCRIPTS_CLASS {
        name: "Scripts";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "execStorage" => scripts_exec_storage),
            (static method "evalStorage" => scripts_eval_storage),
            (static method "compileStorage" => scripts_compile_storage),
            (static method "exec" => scripts_exec),
            (static method "eval" => scripts_eval),
            (static method "dump" => scripts_dump),
            (static method "getTraceString" => scripts_trace_string),
            (static method "dumpStringHeap" => scripts_noop),
            (static method "setCallMissing" => scripts_set_call_missing),
            (static method "getClassNames" => scripts_get_class_names),
            (static getter "textEncoding" => scripts_get_text_encoding),
            (static setter "textEncoding" => scripts_set_text_encoding),
        }
    }
}

// ---------------------------------------------------------------------------
// Plugins / Clipboard / Pad
// ---------------------------------------------------------------------------

fn plugins_link(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    crate::main::plugin::link_plugin(vm, &name)?;
    Ok(Value::Void)
}

fn plugins_unlink(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let res = crate::main::plugin::unload_plugin(vm, &name);
    Ok(Value::Integer(if res { 1 } else { 0 }))
}

fn plugins_get_list(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let names = crate::main::plugin::loaded_plugin_names(vm);
    let items = names.into_iter().map(Value::string).collect();
    Ok(tjs2::new_array(vm, items))
}

native_class! {
    class PluginsImpl: PLUGINS_CLASS {
        name: "Plugins";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "link" => plugins_link),
            (static method "unlink" => plugins_unlink),
            (static method "getList" => plugins_get_list),
        }
    }
}

fn clip_has_format(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let fmt = arg_i64(args, 0);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let has = h.borrow().clipboard_has_text;
    Ok(Value::Integer(if fmt == 1 && has { 1 } else { 0 }))
}

fn clip_get_text(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let hb = h.borrow();
    if hb.clipboard_has_text {
        Ok(Value::string(hb.clipboard.clone()))
    } else {
        Ok(Value::Void)
    }
}

fn clip_set_text(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mut hb = h.borrow_mut();
    hb.clipboard = tjs2::ops::to_string(&val);
    hb.clipboard_has_text = true;
    Ok(())
}

native_class! {
    class ClipboardImpl: CLIPBOARD_CLASS {
        name: "Clipboard";
        state: ();
        members: {
            (method "finalize" => sys_noop),
            (static method "hasFormat" => clip_has_format),
            (static getter "asText" => clip_get_text),
            (static setter "asText" => clip_set_text),
        }
    }
}

#[derive(Default)]
pub struct PadState;

impl tjs2::NativeState for PadState {}

fn pad_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn pad_prop_str_default(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(""))
}
fn pad_prop_zero(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn pad_prop_one(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(1))
}
fn pad_prop_ten(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(10))
}
fn pad_prop_100(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(100))
}
fn pad_prop_255(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(255))
}
fn pad_prop_false(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}
fn pad_setter_ignore(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn pad_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn pad_set_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    vm.put_prop(this, "text", Value::string(text));
    Ok(Value::Void)
}

native_class! {
    class PadImpl: PAD_CLASS {
        name: "Pad";
        state: PadState;
        construct: pad_construct;
        members: {
            (method "finalize" => pad_noop),
            (method "setText" => pad_set_text),
            (getter "text" => pad_prop_str_default),
            (setter "text" => pad_setter_ignore),
            (getter "fileName" => pad_prop_str_default),
            (setter "fileName" => pad_setter_ignore),
            (getter "color" => pad_prop_zero),
            (setter "color" => pad_setter_ignore),
            (getter "visible" => pad_prop_zero),
            (setter "visible" => pad_setter_ignore),
            (getter "title" => pad_prop_str_default),
            (setter "title" => pad_setter_ignore),
            (getter "fontColor" => pad_prop_zero),
            (setter "fontColor" => pad_setter_ignore),
            (getter "fontHeight" => pad_prop_ten),
            (setter "fontHeight" => pad_setter_ignore),
            (getter "fontSize" => pad_prop_ten),
            (setter "fontSize" => pad_setter_ignore),
            (getter "fontBold" => pad_prop_zero),
            (setter "fontBold" => pad_setter_ignore),
            (getter "fontItalic" => pad_prop_zero),
            (setter "fontItalic" => pad_setter_ignore),
            (getter "fontUnderline" => pad_prop_zero),
            (setter "fontUnderline" => pad_setter_ignore),
            (getter "fontStrikeOut" => pad_prop_zero),
            (setter "fontStrikeOut" => pad_setter_ignore),
            (getter "fontFace" => pad_prop_str_default),
            (setter "fontFace" => pad_setter_ignore),
            (getter "readOnly" => pad_prop_one),
            (setter "readOnly" => pad_setter_ignore),
            (getter "wordWrap" => pad_prop_false),
            (setter "wordWrap" => pad_setter_ignore),
            (getter "opacity" => pad_prop_255),
            (setter "opacity" => pad_setter_ignore),
            (getter "showStatusBar" => pad_prop_false),
            (setter "showStatusBar" => pad_setter_ignore),
            (getter "showScrollBars" => pad_prop_false),
            (setter "showScrollBars" => pad_setter_ignore),
            (getter "statusText" => pad_prop_str_default),
            (setter "statusText" => pad_setter_ignore),
            (getter "borderStyle" => pad_prop_zero),
            (setter "borderStyle" => pad_setter_ignore),
            (getter "width" => pad_prop_100),
            (setter "width" => pad_setter_ignore),
            (getter "height" => pad_prop_100),
            (setter "height" => pad_setter_ignore),
            (getter "top" => pad_prop_zero),
            (setter "top" => pad_setter_ignore),
            (getter "left" => pad_prop_zero),
            (setter "left" => pad_setter_ignore),
        }
    }
}

#[allow(dead_code)]
fn _unused_helpers(vm: &mut Vm, _this: ObjId, args: &[Value]) {
    let _ = arg_f64(args, 0);
    let _ = vm;
}
