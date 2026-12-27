use std::sync::Arc;

use krkr_core::main::plugin::{
    find_transition_provider, link_plugin, loaded_plugin_names, register_plugin,
    transition_provider_names, unload_plugin, TransitionProvider, TransitionRequest,
    TransitionSetup,
};
use krkr_plugin::extnagano::PLUGIN as EXTNAGANO_PLUGIN;
use krkr_plugin::extrans::PLUGIN;
use krkr_core::filesystem::StorageManager;
use krkr_core::main::{Host, HostHandle, PluginContext, PluginDef};
use tjs2::{TjsThrow, Value, Vm};

fn test_vm() -> Vm {
    let storage = StorageManager::open(&std::env::temp_dir()).expect("temp storage");
    let host = Host::new(storage, String::new(), true);
    let handle = HostHandle::new(host);
    let empty = tjs2::compile("").expect("compile");
    let mut vm = Vm::new(empty);
    vm.set_host(handle);
    vm
}

struct DupMosaicProvider;
impl TransitionProvider for DupMosaicProvider {
    fn name(&self) -> &'static str {
        "mosaic"
    }
    fn start_transition(
        &self,
        _vm: &mut Vm,
        _req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        Err(TjsThrow::error("unused"))
    }
}

fn register_dup(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_global("ExtransConflictLeak", Value::Integer(3))?;
    ctx.register_transition_provider(Arc::new(DupMosaicProvider))?;
    Ok(())
}

static DUP_PLUGIN: PluginDef = PluginDef {
    name: "test-extrans-conflict.dll",
    register: register_dup,
    unregister: None,
};

#[test]
fn extrans_plugin_links_providers_and_handles_conflicts() {
    register_plugin(&PLUGIN);
    register_plugin(&DUP_PLUGIN);
    let mut vm = test_vm();

    assert_eq!(
        transition_provider_names(&vm),
        vec![
            "crossfade".to_string(),
            "scroll".to_string(),
            "universal".to_string()
        ]
    );

    assert!(link_plugin(&mut vm, "extrans.dll").unwrap());
    assert_eq!(loaded_plugin_names(&vm), vec!["extrans.dll".to_string()]);
    let names = transition_provider_names(&vm);
    for name in [
        "wave",
        "mosaic",
        "turn",
        "rotatezoom",
        "rotatevanish",
        "rotateswap",
        "ripple",
    ] {
        assert!(names.iter().any(|n| n == name), "missing {name}");
        assert_eq!(find_transition_provider(&vm, name).unwrap().name(), name);
    }

    // Linking a conflicting plugin throws and rolls back its earlier registrations.
    let err = link_plugin(&mut vm, "test-extrans-conflict.dll").unwrap_err();
    assert_eq!(err.message(), "Transition mosaic already registerd");
    assert_eq!(loaded_plugin_names(&vm), vec!["extrans.dll".to_string()]);
    assert!(vm.get_global("ExtransConflictLeak").is_void());

    assert!(unload_plugin(&mut vm, "extrans.dll"));
    assert!(loaded_plugin_names(&vm).is_empty());
    let names = transition_provider_names(&vm);
    for name in [
        "wave",
        "mosaic",
        "turn",
        "rotatezoom",
        "rotatevanish",
        "rotateswap",
        "ripple",
    ] {
        assert!(!names.iter().any(|n| n == name), "{name} still registered");
    }
    // Missing plugin transitions resolve to the crossfade fallback.
    assert_eq!(find_transition_provider(&vm, "mosaic").unwrap().name(), "crossfade");

    // Once the name is free the other plugin can take it.
    assert!(link_plugin(&mut vm, "test-extrans-conflict.dll").unwrap());
    assert_eq!(find_transition_provider(&vm, "mosaic").unwrap().name(), "mosaic");
    assert!(unload_plugin(&mut vm, "test-extrans-conflict.dll"));
    assert_eq!(find_transition_provider(&vm, "mosaic").unwrap().name(), "crossfade");

    // Path/case-normalized names load the internal plugin again.
    assert!(link_plugin(&mut vm, "C:/plugins/EXTRANS.DLL").unwrap());
    assert_eq!(loaded_plugin_names(&vm), vec!["extrans.dll".to_string()]);
    assert!(unload_plugin(&mut vm, "EXTRANS.DLL"));
}

#[test]
fn extnagano_plugin_links_all_providers() {
    register_plugin(&EXTNAGANO_PLUGIN);
    let mut vm = test_vm();

    assert!(link_plugin(&mut vm, "extNagano.dll").unwrap());
    assert_eq!(loaded_plugin_names(&vm), vec!["extnagano.dll".to_string()]);
    let names = transition_provider_names(&vm);
    for name in [
        "3duniversal",
        "blurfade",
        "scanline",
        "zoomfade",
        "rgbfade",
        "spin",
        "flutter",
        "book",
        "imagewipe",
        "honeyturn",
        "morphing",
        "multiripple",
    ] {
        assert!(names.iter().any(|n| n == name), "missing {name}");
        assert_eq!(find_transition_provider(&vm, name).unwrap().name(), name);
    }

    assert!(unload_plugin(&mut vm, "extNagano.dll"));
    let names = transition_provider_names(&vm);
    for name in [
        "3duniversal",
        "blurfade",
        "scanline",
        "zoomfade",
        "rgbfade",
        "spin",
        "flutter",
        "book",
        "imagewipe",
        "honeyturn",
        "morphing",
        "multiripple",
    ] {
        assert!(!names.iter().any(|n| n == name), "{name} still registered");
    }
}
