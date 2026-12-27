//! Rust port of the original internal `layerExMovie.dll` plugin
//! (`plugins/LayerExMovie.cpp`). Attaches `openMovie`, `startMovie`,
//! `stopMovie` and `isPlayingMovie` to the core `Layer` class and drives
//! per-layer movie playback through the replaceable movie decoder backend.

use krkr_core::classes::layer_movie::{
    layer_movie_is_playing, layer_movie_open, layer_movie_start, layer_movie_stop,
};
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm,
};

fn lx_open_movie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_movie_open(vm, this, args)
}

fn lx_start_movie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_movie_start(vm, this, args)
}

fn lx_stop_movie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_movie_stop(vm, this, args)
}

fn lx_is_playing_movie(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    layer_movie_is_playing(vm, this, args)
}

pub static MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "openMovie",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(lx_open_movie),
    },
    NativeMemberDef {
        name: "startMovie",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(lx_start_movie),
    },
    NativeMemberDef {
        name: "stopMovie",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(lx_stop_movie),
    },
    NativeMemberDef {
        name: "isPlayingMovie",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(lx_is_playing_movie),
    },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Layer", MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "layerExMovie.dll",
    register,
    unregister: None,
};
