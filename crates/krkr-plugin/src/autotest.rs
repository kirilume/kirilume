//! `autotest.dll` plugin: test-only automation bridge mirroring NimbusVN's
//! `autotest.dll` (`capture`, `write`, `pump`, `click`, `moveTo`,
//! `mouseDown`, `mouseUp`, `keyDown`, `keyUp`, `tapKey`, `type`, `wheel`,
//! `quit`, ...).

use std::time::Duration;

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use krkr_core::classes::layer_core;
use krkr_core::main::host::{arg_i64, arg_str, host_handle};

fn pump_frames(vm: &mut Vm, n: i64) -> Result<i64, TjsThrow> {
    let host = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    for _ in 0..n.max(0) {
        std::thread::sleep(Duration::from_millis(8));
        let now = host.borrow().tick_ms();
        if let Err(e) = krkr_core::classes::timer::poll_events(vm, now) {
            krkr_core::main::app::handle_script_error(vm, &host, e);
        }
        if let Err(e) = layer_core::poll_transitions(vm, now) {
            krkr_core::main::app::handle_script_error(vm, &host, e);
        }
        if let Err(e) = krkr_core::classes::audio::poll_audio(vm, now) {
            krkr_core::main::app::handle_script_error(vm, &host, e);
        }
        if let Err(e) = krkr_core::classes::video::poll_video(vm, now) {
            krkr_core::main::app::handle_script_error(vm, &host, e);
        }
        {
            let mut hb = host.borrow_mut();
            hb.need_render = true;
            hb.frame_count = hb.frame_count.saturating_add(1);
        }
    }
    Ok(n.max(0))
}

fn tap_at(vm: &mut Vm, x: i64, y: i64, button: i64) -> Result<(), TjsThrow> {
    krkr_core::main::input::post_mouse_move(vm, x, y);
    krkr_core::main::input::post_mouse_button(vm, true, button, x, y);
    pump_frames(vm, 2)?;
    krkr_core::main::input::post_mouse_button(vm, false, button, x, y);
    pump_frames(vm, 1)?;
    Ok(())
}

fn set_last_error(vm: &mut Vm, msg: impl Into<String>) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().autotest_last_error = msg.into();
    }
}

fn clear_last_error(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().autotest_last_error.clear();
    }
}

fn make_capture_opaque(canvas: &mut [u8]) {
    for px in canvas.chunks_exact_mut(4) {
        px[3] = 255;
    }
}

fn at_capture(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let path = arg_str(args, 0);
    // Reference capture arms capture, steps one frame, then saves the frame.
    pump_frames(vm, 1)?;
    let (w, h, mut canvas) = layer_core::render_active_frame(vm);
    if image::RgbaImage::from_raw(w, h, canvas.clone()).is_none() {
        set_last_error(vm, "capture: bad buffer size");
        return Ok(Value::bool(false));
    }
    make_capture_opaque(&mut canvas);
    let Some(img_opaque) = image::RgbaImage::from_raw(w, h, canvas.clone()) else {
        set_last_error(vm, "capture: bad buffer size");
        return Ok(Value::bool(false));
    };
    if let Err(e) = img_opaque.save(&path) {
        set_last_error(vm, format!("capture save failed: {}", e));
        return Ok(Value::bool(false));
    }
    if let Some(hh) = host_handle(vm) {
        let mut hb = hh.borrow_mut();
        hb.last_capture = Some((w, h, canvas));
        hb.autotest_last_error.clear();
    }
    Ok(Value::bool(true))
}

fn at_checksum(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(Value::string("0".repeat(16)));
    };
    let hb = h.borrow();
    let Some((w, h, px)) = &hb.last_capture else {
        return Ok(Value::string("0000000000000000"));
    };
    let mut hash: u64 = 1469598103934665603;
    let (w, h) = (*w as usize, *h as usize);
    if px.len() >= w * h * 4 {
        for i in 0..w * h {
            for c in 0..3 {
                hash ^= px[i * 4 + c] as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
    }
    Ok(Value::string(format!("{:016x}", hash)))
}

fn at_brightness(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(Value::Integer(-1));
    };
    let hb = h.borrow();
    let Some((w, h, px)) = &hb.last_capture else {
        return Ok(Value::Integer(-1));
    };
    let (w, h) = (*w as usize, *h as usize);
    if w == 0 || h == 0 || px.len() < w * h * 4 {
        return Ok(Value::Integer(-1));
    }
    let mut sum: u64 = 0;
    for i in 0..w * h {
        let p = &px[i * 4..i * 4 + 4];
        sum += (p[0] as u64 * 299 + p[1] as u64 * 587 + p[2] as u64 * 114) / 1000;
    }
    Ok(Value::Integer((sum / (w as u64 * h as u64)) as i64))
}

fn at_write(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let path = arg_str(args, 0);
    let text = arg_str(args, 1);
    // Reference TVPCreateTextStreamForWrite(path, "") writes UTF-16LE with BOM
    // through the storage layer (normalizing the storage name).
    let res = host_handle(vm)
        .ok_or_else(|| TjsThrow::error("host not available"))
        .and_then(|h| {
            let r = h.borrow().storage.write_text_file(&path, &text, "");
            r.map_err(TjsThrow::error)
        });
    match res {
        Ok(()) => {
            clear_last_error(vm);
            Ok(Value::bool(true))
        }
        Err(e) => {
            set_last_error(vm, e.message());
            Err(e)
        }
    }
}

fn at_pump(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let n = arg_i64(args, 0);
    Ok(Value::Integer(pump_frames(vm, n)?))
}

fn at_click(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    tap_at(vm, x, y, 0)?;
    Ok(Value::Void)
}

fn at_right_click(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    tap_at(vm, x, y, 1)?;
    Ok(Value::Void)
}

fn at_double_click(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    tap_at(vm, x, y, 0)?;
    pump_frames(vm, 1)?;
    tap_at(vm, x, y, 0)?;
    Ok(Value::Void)
}

fn at_move_to(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    krkr_core::main::input::post_mouse_move(vm, x, y);
    Ok(Value::Void)
}

fn at_mouse_down(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    krkr_core::main::input::post_mouse_button(vm, true, 0, x, y);
    Ok(Value::Void)
}

fn at_mouse_up(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    krkr_core::main::input::post_mouse_button(vm, false, 0, x, y);
    Ok(Value::Void)
}

fn at_wheel(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_i64(args, 0);
    let y = arg_i64(args, 1);
    let dy = arg_i64(args, 3);
    let delta = if dy > 0 {
        -120
    } else if dy < 0 {
        120
    } else {
        0
    };
    let shift = krkr_core::main::input::shift_flags(vm);
    krkr_core::main::input::post_wheel(vm, shift, delta, x, y);
    Ok(Value::Void)
}

fn at_key_down(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let Some(vk) = krkr_core::main::input::key_name_to_vk(&name) else {
        return Ok(Value::bool(false));
    };
    krkr_core::main::input::post_key_down(vm, vk);
    Ok(Value::bool(true))
}

fn at_key_up(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let Some(vk) = krkr_core::main::input::key_name_to_vk(&name) else {
        return Ok(Value::bool(false));
    };
    krkr_core::main::input::post_key_up(vm, vk);
    Ok(Value::bool(true))
}

fn at_tap_key(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let hold = arg_i64(args, 1).max(1);
    let Some(vk) = krkr_core::main::input::key_name_to_vk(&name) else {
        return Ok(Value::bool(false));
    };
    krkr_core::main::input::post_key_down(vm, vk);
    pump_frames(vm, hold)?;
    krkr_core::main::input::post_key_up(vm, vk);
    Ok(Value::bool(true))
}

fn at_type(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_str(args, 0);
    krkr_core::main::input::post_text_input(vm, &text);
    Ok(Value::Void)
}

fn at_size(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (w, h) = layer_core::viewport_size(vm);
    Ok(Value::string(format!("{}x{}", w, h)))
}

fn at_set_window_size(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0).max(1) as u32;
    let h = arg_i64(args, 1).max(1) as u32;
    let Some(hh) = host_handle(vm) else {
        return Err(TjsThrow::error("host not available"));
    };
    hh.borrow_mut().window_px = Some((w, h));
    hh.borrow_mut().need_render = true;
    Ok(Value::Integer(1))
}

/// Offscreen capture of the presented OS-window frame (active window scaled
/// and letterboxed into the virtual window viewport, like the platform
/// presenter). `capture()` keeps the reference semantics of capturing the
/// active window content frame itself.
fn at_capture_window(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let path = arg_str(args, 0);
    let (vw, vh) = layer_core::viewport_size(vm);
    let (w, h, canvas) = layer_core::render_presented_frame(vm, vw, vh);
    let img = image::RgbaImage::from_raw(w, h, canvas)
        .ok_or_else(|| TjsThrow::error("captureWindow: bad buffer size"))?;
    img.save(&path)
        .map_err(|e| TjsThrow::error(format!("captureWindow save failed: {}", e)))?;
    Ok(Value::Integer(1))
}

fn at_title(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let hb = h.borrow();
    if let Some(mw) = hb.main_window {
        if let Ok(ws) = vm.native_state::<krkr_core::classes::window::WindowState>(mw) {
            if !ws.caption.is_empty() {
                return Ok(Value::string(ws.caption.clone()));
            }
        }
    }
    Ok(Value::string(hb.title.clone()))
}

fn at_quit(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    krkr_core::classes::window::initiate_termination(vm);
    Ok(Value::Void)
}

fn at_last_error(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let s = host_handle(vm)
        .map(|h| h.borrow().autotest_last_error.clone())
        .unwrap_or_default();
    Ok(Value::string(s))
}

fn at_frame(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        host_handle(vm)
            .map(|h| h.borrow().frame_count as i64)
            .unwrap_or(0),
    ))
}

fn at_log(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let n = arg_i64(args, 0).max(0) as usize;
    let Some(h) = host_handle(vm) else {
        return Ok(Value::string(""));
    };
    let hb = h.borrow();
    let len = hb.log_lines.len();
    let start = len.saturating_sub(n);
    let mut s = hb.log_lines[start..].join("\n");
    if !s.is_empty() {
        s.push('\n');
    }
    Ok(Value::string(s))
}

fn env_flag(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| {
        let s = v.trim().to_ascii_lowercase();
        !(s.is_empty() || s == "0" || s == "false" || s == "no")
    })
}

fn at_offscreen(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let autotest = env_flag("KRKR_RS_AUTOTEST").unwrap_or(false)
        || std::env::var("KRKR_RS_AT_HARNESS").is_ok();
    Ok(Value::bool(env_flag("KRKR_RS_OFFSCREEN").unwrap_or(autotest)))
}

native_class! {
    class AutoTestImpl: AUTOTEST_CLASS {
        name: "AutoTest";
        state: ();
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (static method "capture" => at_capture),
            (static method "captureWindow" => at_capture_window),
            (static method "setWindowSize" => at_set_window_size),
            (static method "write" => at_write),
            (static method "pump" => at_pump),
            (static method "checksum" => at_checksum),
            (static method "brightness" => at_brightness),
            (static method "click" => at_click),
            (static method "rightClick" => at_right_click),
            (static method "doubleClick" => at_double_click),
            (static method "moveTo" => at_move_to),
            (static method "mouseDown" => at_mouse_down),
            (static method "mouseUp" => at_mouse_up),
            (static method "wheel" => at_wheel),
            (static method "keyDown" => at_key_down),
            (static method "keyUp" => at_key_up),
            (static method "tapKey" => at_tap_key),
            (static method "type" => at_type),
            (static method "size" => at_size),
            (static method "title" => at_title),
            (static method "quit" => at_quit),
            (static method "lastError" => at_last_error),
            (static method "frame" => at_frame),
            (static method "log" => at_log),
            (static method "offscreen" => at_offscreen),
        }
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    if ctx.vm().native_classes.contains_key("AutoTest") {
        return Ok(());
    }
    ctx.register_native_class(&AUTOTEST_CLASS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "autotest.dll",
    register,
    unregister: None,
};
