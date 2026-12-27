//! `getabout.dll` plugin: attaches `System.getAboutString`.

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn sys_get_about_string(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let s = host_handle(vm)
        .map(|h| {
            let hb = h.borrow();
            let mut s = hb.version_information.clone();
            if !hb.important_logs.is_empty() {
                s.push_str(&hb.important_logs);
            }
            s
        })
        .unwrap_or_default();
    Ok(Value::string(s))
}

static SYSTEM_MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "getAboutString",
    flags: MemberFlags::STATIC,
    kind: NativeMemberKind::Method(sys_get_about_string),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("System", SYSTEM_MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "getabout.dll",
    register,
    unregister: None,
};
