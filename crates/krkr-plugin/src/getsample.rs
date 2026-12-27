//! `getSample.dll` plugin: legacy `WaveSoundBuffer.getSample` and the
//! `WaveSoundBufferAdd` properties (`sampleValue`, `sampleCount`,
//! `sampleAhead`) plus `setDefaultCounts` / `setDefaultAheads`.

use std::sync::atomic::{AtomicI32, Ordering};

use krkr_core::classes::audio::WaveSoundBufferState;
use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    MemberFlags, NativeClassDef, NativeComponent, NativeMemberDef, NativeMemberKind, NativeState,
    ObjId, TjsThrow, Value, Vm,
};

static DEFAULT_COUNTS: AtomicI32 = AtomicI32::new(100);
static DEFAULT_AHEADS: AtomicI32 = AtomicI32::new(0);

struct SampleState {
    counts: i32,
    aheads: i32,
}

impl Default for SampleState {
    fn default() -> Self {
        SampleState {
            counts: DEFAULT_COUNTS.load(Ordering::Relaxed),
            aheads: DEFAULT_AHEADS.load(Ordering::Relaxed),
        }
    }
}

impl NativeState for SampleState {}

static SAMPLE_STATE_CLASS: NativeClassDef = NativeClassDef {
    name: "__getSampleState",
    base: None,
    make_state: None,
    construct: None,
    finalize: None,
    ops: &tjs2::ClassOps::EMPTY,
    members: &[],
};

fn ensure_state(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    if vm.native_state::<SampleState>(this).is_ok() {
        return Ok(());
    }
    let mut ok = false;
    if let Some(o) = vm.arena.get_mut(this) {
        if let tjs2::ObjectData::Native(store) = &mut o.data {
            if store.find::<SampleState>().is_none() {
                store.components.push(NativeComponent {
                    class: &SAMPLE_STATE_CLASS,
                    state: Box::new(SampleState::default()),
                });
            }
            ok = true;
        }
    }
    if !ok {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.use_vis_buffer = true;
    }
    Ok(())
}

fn arg_int(args: &[Value], idx: usize) -> i64 {
    tjs2::ops::to_integer(args.get(idx).unwrap_or(&Value::Void))
}

fn read_vis_samples(
    vm: &mut Vm,
    this: ObjId,
    numsamples: i64,
    channels: i64,
    aheadsamples: i64,
) -> Vec<i16> {
    let (pcm, in_ch, total_frames, use_vis, playing, cur_pos) = {
        let Ok(st) = vm.native_state::<WaveSoundBufferState>(this) else {
            return Vec::new();
        };
        let Some(pcm) = st.pcm.clone() else {
            return Vec::new();
        };
        let in_ch = st.channels.max(1) as usize;
        let total = st.total_frames.max(0);
        let playing = st.status == "play" && st.voice_id.is_some() && !st.paused;
        let cur = st
            .voice_id
            .and_then(|vid| host_handle(vm).and_then(|h| h.borrow().audio.voice_status(vid)))
            .map(|(pos, _)| pos)
            .unwrap_or(st.sample_position as f64);
        (
            pcm,
            in_ch,
            total,
            st.use_vis_buffer,
            playing,
            cur,
        )
    };
    if !use_vis || !playing || total_frames <= 0 || numsamples <= 0 {
        return Vec::new();
    }
    if channels != in_ch as i64 && channels != 1 {
        return Vec::new();
    }
    let out_ch = channels as usize;
    let mut out = Vec::with_capacity((numsamples * out_ch as i64) as usize);
    let mut remaining = numsamples;
    let mut off = (cur_pos.round() as i64 + aheadsamples).rem_euclid(total_frames);
    while remaining > 0 {
        let avail = (total_frames - off).min(remaining);
        if avail <= 0 {
            break;
        }
        for i in 0..avail {
            let frame = (off + i) as usize;
            if out_ch == 1 {
                let mut sum = 0i64;
                for c in 0..in_ch {
                    sum += pcm.get(frame * in_ch + c).copied().unwrap_or(0) as i64;
                }
                out.push((sum / in_ch as i64) as i16);
            } else {
                for c in 0..in_ch {
                    out.push(pcm.get(frame * in_ch + c).copied().unwrap_or(0));
                }
            }
        }
        remaining -= avail;
        off = (off + avail) % total_frames;
    }
    out
}

/// Legacy `WaveSoundBuffer.getSample(n)`.
fn wsb_get_sample(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let n = if args.is_empty() { 100 } else { arg_int(args, 0) };
    if n <= 0 {
        return Ok(Value::Void);
    }
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.use_vis_buffer = true;
    }
    let buf = read_vis_samples(vm, this, n, 1, 0);
    let mut c = 0i64;
    let mut sum = 0i64;
    for &v in buf.iter().take(n as usize) {
        if v >= 0 {
            sum += v as i64;
            c += 1;
        }
    }
    Ok(Value::Integer(if c > 0 { sum / c } else { 0 }))
}

fn wsb_get_sample_value(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if vm.native_state::<WaveSoundBufferState>(this).is_err() {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    ensure_state(vm, this)?;
    let (counts, aheads) = {
        let st = vm.native_state::<SampleState>(this)?;
        (st.counts.max(0), st.aheads)
    };
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.use_vis_buffer = true;
    }
    let buf = read_vis_samples(vm, this, counts as i64, 1, aheads as i64);
    let cnt = (buf.len() as i64).min(counts as i64) as usize;
    let mut imax = 0i32;
    for &v in buf.iter().take(cnt) {
        imax = imax.max((v as i32).abs());
    }
    let max = imax as f64 / 32768.0;
    Ok(Value::Real(max * max))
}

fn wsb_get_sample_count(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if vm.native_state::<WaveSoundBufferState>(this).is_err() {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    ensure_state(vm, this)?;
    Ok(Value::Integer(
        vm.native_state::<SampleState>(this)?.counts as i64
    ))
}

fn wsb_set_sample_count(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    if vm.native_state::<WaveSoundBufferState>(this).is_err() {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    ensure_state(vm, this)?;
    let c = tjs2::ops::to_integer(&val).max(0) as i32;
    vm.native_state_mut::<SampleState>(this)?.counts = c;
    Ok(())
}

fn wsb_get_sample_ahead(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if vm.native_state::<WaveSoundBufferState>(this).is_err() {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    ensure_state(vm, this)?;
    Ok(Value::Integer(
        vm.native_state::<SampleState>(this)?.aheads as i64
    ))
}

fn wsb_set_sample_ahead(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    if vm.native_state::<WaveSoundBufferState>(this).is_err() {
        return Err(TjsThrow::error("not a WaveSoundBuffer"));
    }
    ensure_state(vm, this)?;
    let a = tjs2::ops::to_integer(&val) as i32;
    vm.native_state_mut::<SampleState>(this)?.aheads = a;
    Ok(())
}

fn wsb_set_default_counts(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let c = arg_int(args, 0) as i32;
    DEFAULT_COUNTS.store(c, Ordering::Relaxed);
    Ok(Value::Void)
}

fn wsb_set_default_aheads(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let c = arg_int(args, 0) as i32;
    DEFAULT_AHEADS.store(c, Ordering::Relaxed);
    Ok(Value::Void)
}

static MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef {
        name: "getSample",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Method(wsb_get_sample),
    },
    NativeMemberDef {
        name: "sampleValue",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(wsb_get_sample_value),
            set: None,
        },
    },
    NativeMemberDef {
        name: "sampleCount",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(wsb_get_sample_count),
            set: Some(wsb_set_sample_count),
        },
    },
    NativeMemberDef {
        name: "sampleAhead",
        flags: MemberFlags::NONE,
        kind: NativeMemberKind::Property {
            get: Some(wsb_get_sample_ahead),
            set: Some(wsb_set_sample_ahead),
        },
    },
    NativeMemberDef {
        name: "setDefaultCounts",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(wsb_set_default_counts),
    },
    NativeMemberDef {
        name: "setDefaultAheads",
        flags: MemberFlags::STATIC,
        kind: NativeMemberKind::Method(wsb_set_default_aheads),
    },
];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("WaveSoundBuffer", MEMBERS)
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "getSample.dll",
    register,
    unregister: None,
};
