//! Timer and AsyncTrigger native classes.
//!
//! Mirrors `core/script/tjsNativeTimer.cpp`, `tjsNativeAsyncTrigger.cpp` and
//! the event part of `core/main/TVPEvent.cpp`: timer ticks post `onTimer`
//! events into the script event queue (normal/exclusive/idle priority) and
//! AsyncTrigger posts `onFire` events; delivery happens in a separate event
//! pass driven by the app loop.

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::main::events::{
    cancel_source_events, deliver_all_events, post_event_h, EPT_DISCARDABLE, EPT_EXCLUSIVE,
    EPT_IDLE, EPT_NORMAL, EPT_POST,
};
use crate::main::host::{arg, arg_str, host_handle, HostHandle};

const FRAC_BITS: i64 = 16;
const FRAC: f64 = 65536.0;

// ---------------------------------------------------------------------------
// Action owner invocation
// ---------------------------------------------------------------------------

/// Build the event dictionary passed to action owners (`{type, target}`).
fn make_action_event(vm: &mut Vm, type_name: &str, this: ObjId) -> Value {
    let ev = tjs2::new_dictionary(vm);
    if let Value::Object(id) = ev {
        vm.put_prop(id, "type", Value::string(type_name));
        vm.put_prop(id, "target", Value::Object(this));
    }
    ev
}

/// Invoke an action owner (`ActionOwner` + `ActionName`) with an event object.
fn invoke_action_owner(
    vm: &mut Vm,
    target: &Value,
    action_name: &str,
    ev: Value,
) -> Result<(), TjsThrow> {
    let Value::Object(id) = target else {
        return Ok(());
    };
    let fid = *id;
    if action_name.is_empty() {
        // Empty action name: call the owner object / closure itself.
        if matches!(target, Value::Object(_)) {
            vm.call_value(target.clone(), None, vec![ev])?;
        }
        return Ok(());
    }
    let is_closure = vm
        .arena
        .get(fid)
        .map(|o| matches!(o.data, tjs2::ObjectData::Closure(_)))
        .unwrap_or(false);
    if is_closure {
        vm.call_value(Value::Object(fid), None, vec![ev])?;
    } else {
        vm.call_method(Value::Object(fid), action_name, vec![ev])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Timer
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct TimerState {
    pub target: Value,
    pub action_name: String,
    /// Interval in 1/65536 ms fixed-point units (like the original).
    pub interval: i64,
    pub enabled: bool,
    pub capacity: i64,
    pub mode: i64,
    /// Next tick in 1/65536 ms fixed-point units.
    pub next_tick: i64,
    pub counter: u16,
}

impl Default for TimerState {
    fn default() -> Self {
        TimerState {
            target: Value::Void,
            action_name: "action".to_string(),
            interval: 1000,
            enabled: false,
            capacity: 6,
            mode: 0,
            next_tick: 0,
            counter: 0,
        }
    }
}

fn now_fixed(h: &HostHandle) -> i64 {
    h.borrow().tick_ms() << FRAC_BITS
}

fn timer_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let target = arg(args, 0);
    let action_name = match args.get(1) {
        None | Some(Value::Void) => "action".to_string(),
        Some(v) => tjs2::ops::to_string(v),
    };
    {
        let st = vm.native_state_mut::<TimerState>(this)?;
        st.target = target;
        st.action_name = action_name;
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.timers.push(this);
        // A new Timer may have overwritten the only script reference to an
        // older one; check for unreachable timers at the next idle poll.
        hb.timer_gc_requested = true;
    }
    Ok(Value::Void)
}

impl tjs2::NativeState for TimerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = &self.target {
            out.push(*id);
        }
    }
}

impl tjs2::NativeState for AsyncTriggerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = &self.target {
            out.push(*id);
        }
    }
}

fn timer_on_timer(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (target, action_name) = {
        let st = vm.native_state::<TimerState>(this)?;
        (st.target.clone(), st.action_name.clone())
    };
    if action_owner_invalid(vm, &target) {
        // The action target (or a closure's bound `this`) has been
        // invalidated. The reference engine's refcounted Timer is destroyed
        // once script drops it; stop instead of raising "invalid object" on
        // every interval.
        if let Ok(st) = vm.native_state_mut::<TimerState>(this) {
            st.enabled = false;
        }
        if let Some(h) = host_handle(vm) {
            cancel_source_events(&h, this);
        }
        return Ok(Value::Void);
    }
    let ev = make_action_event(vm, "onTimer", this);
    invoke_action_owner(vm, &target, &action_name, ev)?;
    Ok(Value::Void)
}

fn action_owner_invalid(vm: &Vm, target: &Value) -> bool {
    let Value::Object(id) = target else {
        return false;
    };
    match vm.arena.get(*id) {
        None => true,
        Some(o) if o.invalidated => true,
        Some(o) => match &o.data {
            tjs2::ObjectData::Closure(fo) => fo
                .this_obj
                .map(|t| vm.arena.get(t).map(|o| o.invalidated).unwrap_or(true))
                .unwrap_or(false),
            _ => false,
        },
    }
}

fn timer_get_interval(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<TimerState>(this)?;
    Ok(Value::Real(st.interval as f64 / FRAC))
}

fn timer_set_interval(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let raw = tjs2::ops::to_real(&val) * FRAC;
    let iv = if raw.is_finite() && raw > 0.0 {
        (raw + 0.5) as i64
    } else {
        0
    };
    let h = host_handle(vm);
    let now = h.as_ref().map(now_fixed).unwrap_or(0);
    let st = vm.native_state_mut::<TimerState>(this)?;
    st.interval = iv;
    if st.enabled {
        if let Some(h) = &h {
            h.borrow_mut()
                .events
                .cancel(Some(this), Some(this), "onTimer", 0);
        }
        st.next_tick = now + st.interval;
    }
    Ok(())
}

fn timer_get_enabled(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<TimerState>(this)?;
    Ok(Value::bool(st.enabled))
}

fn timer_set_enabled(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let on = tjs2::ops::truthy(&val);
    let h = host_handle(vm);
    let now = h.as_ref().map(now_fixed).unwrap_or(0);
    let st = vm.native_state_mut::<TimerState>(this)?;
    st.enabled = on;
    if let Some(h) = &h {
        if on {
            st.next_tick = now + st.interval;
        } else {
            h.borrow_mut()
                .events
                .cancel(Some(this), Some(this), "onTimer", 0);
        }
    }
    Ok(())
}

fn timer_get_capacity(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<TimerState>(this)?;
    Ok(Value::Integer(st.capacity))
}

fn timer_set_capacity(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<TimerState>(this)?;
    st.capacity = tjs2::ops::to_integer(&val);
    Ok(())
}

fn timer_get_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<TimerState>(this)?;
    Ok(Value::Integer(st.mode))
}

fn timer_set_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<TimerState>(this)?;
    st.mode = tjs2::ops::to_integer(&val);
    Ok(())
}

native_class! {
    class TimerImpl: TIMER_CLASS {
        name: "Timer";
        state: TimerState;
        construct: timer_construct;
        members: {
            (method "finalize" => timer_noop),
            (method "onTimer" => timer_on_timer),
            (getter "interval" => timer_get_interval),
            (setter "interval" => timer_set_interval),
            (getter "enabled" => timer_get_enabled),
            (setter "enabled" => timer_set_enabled),
            (getter "capacity" => timer_get_capacity),
            (setter "capacity" => timer_set_capacity),
            (getter "mode" => timer_get_mode),
            (setter "mode" => timer_set_mode),
        }
    }
}

fn timer_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

// ---------------------------------------------------------------------------
// AsyncTrigger
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AsyncTriggerState {
    pub target: Value,
    pub action_name: String,
    pub cached: bool,
    pub mode: i64,
}

impl Default for AsyncTriggerState {
    fn default() -> Self {
        AsyncTriggerState {
            target: Value::Void,
            action_name: "action".to_string(),
            cached: true,
            mode: 0,
        }
    }
}

fn async_trigger_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let target = arg(args, 0);
    let action_name = match args.get(1) {
        None | Some(Value::Void) => "action".to_string(),
        Some(v) => tjs2::ops::to_string(v),
    };
    {
        let st = vm.native_state_mut::<AsyncTriggerState>(this)?;
        st.target = target;
        st.action_name = action_name;
    }
    Ok(Value::Void)
}

fn prio_flags(mode: i64) -> u32 {
    match mode {
        1 => EPT_EXCLUSIVE,
        2 => EPT_IDLE,
        _ => EPT_NORMAL,
    }
}

fn trigger_trigger(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (cached, mode) = {
        let st = vm.native_state::<AsyncTriggerState>(this)?;
        (st.cached, st.mode)
    };
    if let Some(h) = host_handle(vm) {
        if cached {
            cancel_source_events(&h, this);
        }
        let flags = EPT_POST | prio_flags(mode);
        post_event_h(&h, Some(this), Some(this), "onFire", 0, flags, Vec::new());
    }
    Ok(Value::Void)
}

fn trigger_cancel(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Some(h) = host_handle(vm) {
        cancel_source_events(&h, this);
    }
    Ok(Value::Void)
}

fn trigger_on_fire(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (target, action_name) = {
        let st = vm.native_state::<AsyncTriggerState>(this)?;
        (st.target.clone(), st.action_name.clone())
    };
    let ev = make_action_event(vm, "onFire", this);
    invoke_action_owner(vm, &target, &action_name, ev)?;
    Ok(Value::Void)
}

fn trigger_get_cached(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<AsyncTriggerState>(this)?;
    Ok(Value::bool(st.cached))
}

fn trigger_set_cached(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::truthy(&val);
    let st = vm.native_state_mut::<AsyncTriggerState>(this)?;
    if st.cached != v {
        st.cached = v;
        if let Some(h) = host_handle(vm) {
            cancel_source_events(&h, this);
        }
    }
    Ok(())
}

fn trigger_get_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<AsyncTriggerState>(this)?;
    Ok(Value::Integer(st.mode))
}

fn trigger_set_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<AsyncTriggerState>(this)?;
    if st.mode != v {
        st.mode = v;
        if let Some(h) = host_handle(vm) {
            cancel_source_events(&h, this);
        }
    }
    Ok(())
}

native_class! {
    class AsyncTriggerImpl: ASYNC_TRIGGER_CLASS {
        name: "AsyncTrigger";
        state: AsyncTriggerState;
        construct: async_trigger_construct;
        members: {
            (method "finalize" => timer_noop),
            (method "trigger" => trigger_trigger),
            (method "cancel" => trigger_cancel),
            (method "onFire" => trigger_on_fire),
            (getter "cached" => trigger_get_cached),
            (setter "cached" => trigger_set_cached),
            (getter "mode" => trigger_get_mode),
            (setter "mode" => trigger_set_mode),
        }
    }
}

// ---------------------------------------------------------------------------
// Engine-side scheduling helpers (called by the app loop)
// ---------------------------------------------------------------------------

/// Advance timers to `now` (ms) and post `onTimer` events (`tTVPTimerThread`).
fn poll_timers(vm: &mut Vm, now_ms: i64) -> Result<(), TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(());
    };
    let ids = h.borrow().timers.clone();
    let curtick = now_ms << FRAC_BITS;
    let mut fires: Vec<(ObjId, u32)> = Vec::new();
    let mut dead: Vec<ObjId> = Vec::new();
    for &id in &ids {
        if vm.arena.get(id).is_none() {
            dead.push(id);
            continue;
        }
        let Ok(st) = vm.native_state_mut::<TimerState>(id) else {
            dead.push(id);
            continue;
        };
        if !st.enabled || st.interval == 0 {
            continue;
        }
        if st.next_tick < curtick {
            let n = (curtick - st.next_tick) / st.interval + 1;
            if n > 40 {
                // too large amount of events at once; discard rest
                st.next_tick = curtick + st.interval;
                fires.push((id, 1));
            } else {
                st.next_tick += n * st.interval;
                fires.push((id, n as u32));
            }
        }
    }
    if !dead.is_empty() {
        h.borrow_mut().timers.retain(|x| !dead.contains(x));
    }
    for (id, n) in fires {
        fire_timer(vm, &h, id, n)?;
    }
    Ok(())
}

/// `tTJSNI_BaseTimer::Fire`: post up to `capacity - queued` onTimer events.
fn fire_timer(vm: &mut Vm, h: &HostHandle, id: ObjId, n: u32) -> Result<(), TjsThrow> {
    let Ok(st) = vm.native_state::<TimerState>(id) else {
        return Ok(());
    };
    let (counter, capacity, mode) = (st.counter, st.capacity, st.mode);
    let cap = if capacity == 0 { 65535 } else { capacity };
    let count = h
        .borrow()
        .events
        .count(Some(id), Some(id), "onTimer", 0) as i64;
    let more = cap - count;
    if more <= 0 {
        return Ok(());
    }
    let n = (n as i64).min(more) as u32;
    let tag = 1 + ((counter as u32) << 1);
    let flags = EPT_POST | EPT_DISCARDABLE | prio_flags(mode);
    for _ in 0..n {
        post_event_h(h, Some(id), Some(id), "onTimer", tag, flags, Vec::new());
    }
    let st = vm.native_state_mut::<TimerState>(id)?;
    st.counter = counter.wrapping_add(1);
    Ok(())
}

/// Poll timers and run one event delivery pass. Returns true if any callback
/// may have run.
pub fn poll_events(vm: &mut Vm, now: i64) -> Result<bool, TjsThrow> {
    if let Some(h) = host_handle(vm) {
        crate::main::input::process_queued_input(vm, &h)?;
        // Collect unreferenced timers while the VM is idle so a Timer that
        // replaced an older one stops firing before its action target dies.
        let collect = h.borrow().timer_gc_requested;
        if collect && vm.can_collect_gc() {
            h.borrow_mut().timer_gc_requested = false;
            let mut roots = Vec::new();
            h.borrow_mut().collect_gc_roots(vm, &mut roots);
            vm.collect_garbage(&roots);
        }
    }
    poll_timers(vm, now)?;
    deliver_all_events(vm)
}

#[allow(dead_code)]
fn _keep_helpers(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let _ = arg_str(args, 0);
    let _ = vm.native_state::<TimerState>(this)?;
    Ok(Value::Void)
}
