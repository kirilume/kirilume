//! Engine startup: storage + host + VM + native classes + plugins + the
//! `patch.tjs` / `startup.tjs` / `AfterStartup.tjs` boot sequence.
//!
//! Shared by the winit host (`app.rs`), the launcher's embedded engine
//! (`embed.rs`) and the wasm/web host.

use std::path::Path;
use std::sync::Arc;

use tjs2::{TjsThrow, Value, Vm};

use crate::filesystem::storage::StorageManager;
use crate::filesystem::vfs::Vfs;
use crate::main::host::{Host, HostHandle};
use crate::util::log_line;

const INIT_CONSTS: &str = include_str!("init_consts.tjs");

pub(crate) fn log_boot(msg: &str) {
    log_line(msg);
}

/// Render a thrown value (Exception object or primitive) for diagnostics.
pub(crate) fn describe_throw(vm: &Vm, err: &TjsThrow) -> String {
    let base = if let Value::Object(id) = err.value() {
        if let Some(o) = vm.arena.get(*id) {
            let msg = match o.props.get("message") {
                Some(tjs2::PropSlot::Data(Value::String(s))) => Some(s.to_string()),
                _ => None,
            };
            let trace = match o.props.get("trace") {
                Some(tjs2::PropSlot::Data(Value::String(s))) if !s.is_empty() => Some(s.to_string()),
                _ => None,
            };
            if let Some(m) = msg {
                match trace {
                    Some(t) => format!("{}\n{}", m, t),
                    None => m,
                }
            } else {
                err.message()
            }
        } else {
            err.message()
        }
    } else {
        err.message()
    };
    if err.trace().is_empty() {
        base
    } else {
        format!("{}\n[trace: {}]", base, err.trace_string())
    }
}

/// Handle an uncaught script exception through `System.exceptionHandler`.
pub fn handle_script_error(vm: &mut Vm, host: &HostHandle, err: TjsThrow) -> bool {
    let desc = describe_throw(vm, &err);
    let handler = host.borrow().exception_handler.clone();
    if let Value::Object(_) = handler {
        let thrown = tjs2::exception_value(vm, err);
        match vm.invoke_value(handler, None, vec![thrown]) {
            Ok(v) => {
                if tjs2::ops::truthy(&v) {
                    return true;
                }
            }
            Err(e) => {
                eprintln!("[exceptionHandler failed] {}", describe_throw(vm, &e));
                return true;
            }
        }
    }
    eprintln!("uncaught script exception: {}", desc);
    false
}

pub(crate) fn env_flag(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| {
        let s = v.trim().to_ascii_lowercase();
        !(s.is_empty() || s == "0" || s == "false" || s == "no")
    })
}

/// `KRKR_RS_SILENT` (no audio output stream).
pub(crate) fn silent_env() -> bool {
    env_flag("KRKR_RS_SILENT").unwrap_or(false)
}

// Only the standalone winit host (`main::app`, excluded on iOS) calls this;
// keep the cfg in sync so iOS does not warn about dead code.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub(crate) fn boot_vm(data_path: &Path, silent: bool) -> Result<(Vm, HostHandle), String> {
    boot_vm_with_vfs(data_path, silent, None, None)
}


/// Boot the VM. `pre_startup` runs after native classes / plugins are loaded
/// and before `patch.tjs` / `startup.tjs` execute (the launcher installs its
/// modal presenter and input pump there). `vfs` overrides the host filesystem
/// backend (defaults to the native `std::fs` VFS; the web build passes OPFS).
pub(crate) fn boot_vm_with_vfs(
    data_path: &Path,
    silent: bool,
    pre_startup: Option<&mut dyn FnMut(&mut Vm)>,
    vfs: Option<Arc<dyn Vfs>>,
) -> Result<(Vm, HostHandle), String> {
    // wasm32 has no std clock: feed the TJS2 Date/Math builtins from the JS
    // host (Date.now via util::unix_now).
    #[cfg(target_arch = "wasm32")]
    tjs2::set_clock_ms(|| crate::util::unix_now().as_secs_f64() * 1000.0);
    let storage = match vfs {
        Some(v) => StorageManager::open_with(data_path, v)?,
        None => StorageManager::open(data_path)?,
    };
    let host = Host::new(storage, String::new(), silent);
    let handle = HostHandle::new(host);

    let empty = tjs2::compile("").map_err(|e| e.to_string())?;
    let mut vm = Vm::new(empty);
    vm.set_host(handle.clone());
    {
        let hr = handle.clone();
        let ht = handle.clone();
        let hw = handle.clone();
        let hwt = handle.clone();
        vm.set_io(tjs2::VmIo {
            read: Box::new(move |name| hr.borrow().storage.read(name)),
            read_text: Box::new(move |name, mode| ht.borrow().storage.read_text_mode(name, mode)),
            write: Box::new(move |name, data| hw.borrow().storage.write(name, data)),
            write_text: Box::new(move |name, text, mode| {
                hwt.borrow().storage.write_text_file(name, text, mode)
            }),
            read_bin: {
                let hrb = handle.clone();
                Box::new(move |name, mode| hrb.borrow().storage.read_bin_mode(name, mode))
            },
            write_bin: {
                let hwb = handle.clone();
                Box::new(move |name, data, mode| {
                    hwb.borrow().storage.write_bin_file(name, data, mode)
                })
            },
        });
        vm.set_storage_hooks(tjs2::StorageHooks {
            read_bin: Box::new(|vm, name, mode| {
                crate::main::plugin::storage_read_bin_vm(vm, name, mode)
            }),
            read_text: Box::new(|vm, name, mode| {
                crate::main::plugin::storage_read_text_vm(vm, name, mode)
            }),
            write_bin: Box::new(|vm, name, data, mode| {
                crate::main::plugin::storage_write_bin_vm(vm, name, data, mode)
            }),
            write_text: Box::new(|vm, name, text, mode| {
                crate::main::plugin::storage_write_text_vm(vm, name, text, mode)
            }),
        });
    }
    crate::classes::install(&mut vm, handle.clone())
        .map_err(|e| format!("register native classes: {}", e.message()))?;

    // Original TVPInitTJSScript constants (layer types, cursors, key codes...).
    let init_prog = tjs2::compile(INIT_CONSTS)
        .map_err(|e| format!("compile init constants: {}", e))?;
    if let Err(e) = vm.execute_program(init_prog) {
        if !handle_script_error(&mut vm, &handle, e.clone()) {
            return Err(format!("init constants failed: {}", e.message()));
        }
    }

    // Internal plugins are linked before the startup scripts
    // (TVPLoadPluigins -> TVPLoadInternalPlugins); xp3filter.dll installs the
    // XP3 extraction filter here so encrypted archives become readable.
    crate::main::plugin::load_internal_plugins(&mut vm)
        .map_err(|e| format!("load internal plugins: {}", e.message()))?;
    // The AutoTest bridge is a plugin (reference harness scripts link it via
    // Plugins.link); keep the old KRKR_RS_AUTOTEST=1 convenience behavior.
    if std::env::var("KRKR_RS_AUTOTEST").ok().as_deref() == Some("1") {
        let _ = crate::main::plugin::link_plugin(&mut vm, "autotest.dll");
    }

    if let Some(hook) = pre_startup {
        hook(&mut vm);
    }

    // Loose patch syntax: patch.tjs in the project directory runs before
    // startup.tjs (TVPExecuteStartupScript); errors are logged but non-fatal.
    let vfs = handle.borrow().storage.vfs();
    let project_patch = handle.borrow().storage.base_dir.join("patch.tjs");
    if vfs.is_file(&project_patch) {
        log_boot(&format!("(info) Loading patch script : {}", project_patch.display()));
        match vfs.read(&project_patch) {
            Ok(bytes) => {
                let r = if tjs2::legacy::is_tjs2_bytecode(&bytes) {
                    vm.eval_bytecode_with_this("patch.tjs", &bytes, None)
                } else {
                    let src = crate::filesystem::storage::decode_text_file(&bytes, None);
                    vm.eval_source(&src)
                };
                if let Err(e) = r {
                    eprintln!(
                        "startup_patch_fail\n{}",
                        describe_throw(&vm, &e)
                    );
                }
            }
            Err(e) => eprintln!(
                "cannot read patch script {}: {}",
                project_patch.display(),
                e
            ),
        }
    }

    // startup.tjs (uses Scripts.execStorage for the KAG system scripts).
    let startup_bytes = {
        let h = handle.borrow();
        h.storage.read("startup.tjs")
    };
    let startup_bytes = match startup_bytes {
        Some(s) => s,
        None => return Err(format!("startup.tjs not found in {}", data_path.display())),
    };
    let startup_result = if tjs2::legacy::is_tjs2_bytecode(&startup_bytes) {
        vm.eval_bytecode_with_this("startup.tjs", &startup_bytes, None)
    } else {
        let startup = crate::filesystem::storage::decode_text_file(&startup_bytes, None);
        vm.eval_source(&startup)
    };
    match startup_result {
        Ok(_) => {}
        Err(e) => {
            // Reference TVPExecuteStartupScript: when startup.tjs throws and a
            // `System/Initialize.tjs` storage exists, the failure is tolerated
            // and Initialize.tjs is executed directly instead.
            let has_init = handle.borrow().storage.exists("System/Initialize.tjs");
            if has_init {
                let init_bytes = handle.borrow().storage.read("System/Initialize.tjs");
                if let Some(init_bytes) = init_bytes {
                    let r = if tjs2::legacy::is_tjs2_bytecode(&init_bytes) {
                        vm.eval_bytecode_with_this("System/Initialize.tjs", &init_bytes, None)
                    } else {
                        let src =
                            crate::filesystem::storage::decode_text_file(&init_bytes, None);
                        vm.eval_source(&src)
                    };
                    if let Err(e2) = r {
                        let desc = describe_throw(&vm, &e2);
                        if !handle_script_error(&mut vm, &handle, e2) {
                            return Err(format!("startup failed: {}", desc));
                        }
                    }
                }
            } else {
                let desc = describe_throw(&vm, &e);
                if !handle_script_error(&mut vm, &handle, e) {
                    return Err(format!("startup failed: {}", desc));
                }
            }
        }
    }
    // Reference TVPExecuteStartupScript sets TVPStartupSuccess after
    // startup.tjs returns; System.exit/terminate called during startup
    // (e.g. FHA's -debugwin check) are ignored.
    handle.borrow_mut().startup_success = true;

    // TVPExecuteStartupScript: optional loose AfterStartup.tjs.
    let after_startup = handle.borrow().storage.base_dir.join("AfterStartup.tjs");
    if vfs.is_file(&after_startup) {
        if let Ok(bytes) = vfs.read(&after_startup) {
            let _ = if tjs2::legacy::is_tjs2_bytecode(&bytes) {
                vm.eval_bytecode_with_this("AfterStartup.tjs", &bytes, None)
            } else {
                let src = crate::filesystem::storage::decode_text_file(&bytes, None);
                vm.eval_source(&src)
            };
        }
    }
    Ok((vm, handle))
}
