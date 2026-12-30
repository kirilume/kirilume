//! Script event queue, mirroring `core/main/TVPEvent.cpp`.
//!
//! Events are posted by timers, async triggers and the engine itself and are
//! delivered at the next event flush in priority order (exclusive, input
//! events handled by the app, normal, idle, continuous handlers).  Events
//! posted while a pass is running are not delivered until the next pass,
//! which mirrors the sequence-number snapshot of the original engine.

use std::collections::VecDeque;

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::main::host::host_handle;

pub const EPT_POST: u32 = 0x00;
pub const EPT_REMOVE_POST: u32 = 0x01;
pub const EPT_IMMEDIATE: u32 = 0x02;
pub const EPT_METHOD_MASK: u32 = 0x0f;

pub const EPT_DISCARDABLE: u32 = 0x10;

pub const EPT_NORMAL: u32 = 0x00;
pub const EPT_EXCLUSIVE: u32 = 0x20;
pub const EPT_IDLE: u32 = 0x40;
pub const EPT_PRIO_MASK: u32 = 0xe0;

#[derive(Clone)]
pub struct QueuedEvent {
    pub source: Option<ObjId>,
    pub target: Option<ObjId>,
    pub name: String,
    pub tag: u32,
    pub prio: u32,
    pub discardable: bool,
    pub seq: u64,
    pub args: Vec<Value>,
}

impl QueuedEvent {
    fn matches(
        &self,
        source: Option<ObjId>,
        target: Option<ObjId>,
        name: &str,
        tag: u32,
    ) -> bool {
        self.source == source
            && self.target == target
            && self.name == name
            && (tag == 0 || self.tag == tag)
    }
}

#[derive(Default)]
pub struct EventSystem {
    pub queue: VecDeque<QueuedEvent>,
    pub seq: u64,
    pub to_process: u64,
    pub exclusive_posted: bool,
    pub interrupting: bool,
    /// Last host tick (ms) at which continuous handlers were delivered; used
    /// to pace continuous handlers at the 60fps logic rate while the render
    /// loop runs uncapped.
    pub last_continuous_ms: Option<i64>,
}

impl EventSystem {
    fn post_raw(
        &mut self,
        source: Option<ObjId>,
        target: Option<ObjId>,
        name: &str,
        tag: u32,
        flags: u32,
        args: Vec<Value>,
        evdisabled: bool,
    ) {
        let discardable = flags & EPT_DISCARDABLE != 0;
        if discardable && (self.interrupting || evdisabled) {
            return;
        }
        let method = flags & EPT_METHOD_MASK;
        if method == EPT_REMOVE_POST {
            self.queue.retain(|e| !e.matches(source, target, name, tag));
        }
        let prio = flags & EPT_PRIO_MASK;
        let seq = self.seq;
        self.queue.push_back(QueuedEvent {
            source,
            target,
            name: name.to_string(),
            tag,
            prio,
            discardable,
            seq,
            args,
        });
        if prio == EPT_EXCLUSIVE {
            self.exclusive_posted = true;
        }
    }

    pub fn count(
        &self,
        source: Option<ObjId>,
        target: Option<ObjId>,
        name: &str,
        tag: u32,
    ) -> usize {
        self.queue
            .iter()
            .filter(|e| e.matches(source, target, name, tag))
            .count()
    }

    pub fn are_in_queue(
        &self,
        source: Option<ObjId>,
        target: Option<ObjId>,
        name: &str,
        tag: u32,
    ) -> bool {
        self.queue.iter().any(|e| e.matches(source, target, name, tag))
    }

    pub fn cancel(
        &mut self,
        source: Option<ObjId>,
        target: Option<ObjId>,
        name: &str,
        tag: u32,
    ) -> usize {
        let before = self.queue.len();
        self.queue.retain(|e| !e.matches(source, target, name, tag));
        before - self.queue.len()
    }

    pub fn cancel_source(&mut self, source: ObjId) -> usize {
        let before = self.queue.len();
        self.queue.retain(|e| e.source != Some(source));
        before - self.queue.len()
    }
}

/// Post a script event using the host handle (`TVPPostEvent`).
pub fn post_event_h(
    h: &crate::main::host::HostHandle,
    source: Option<ObjId>,
    target: Option<ObjId>,
    name: &str,
    tag: u32,
    flags: u32,
    args: Vec<Value>,
) {
    let evdisabled = h.borrow().event_disabled;
    h.borrow_mut()
        .events
        .post_raw(source, target, name, tag, flags, args, evdisabled);
}

pub fn cancel_source_events(h: &crate::main::host::HostHandle, source: ObjId) {
    h.borrow_mut().events.cancel_source(source);
}

pub fn count_events(
    h: &crate::main::host::HostHandle,
    source: Option<ObjId>,
    target: Option<ObjId>,
    name: &str,
    tag: u32,
) -> usize {
    h.borrow().events.count(source, target, name, tag)
}

fn deliver_prio(vm: &mut Vm, prio: u32) -> Result<bool, TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(false);
    };
    let mut ran = false;
    loop {
        let ev = {
            let mut hb = h.borrow_mut();
            let tp = hb.events.to_process;
            let pos = hb
                .events
                .queue
                .iter()
                .position(|e| e.prio == prio && e.seq <= tp);
            match pos {
                Some(i) => hb.events.queue.remove(i),
                None => None,
            }
        };
        let Some(ev) = ev else {
            break;
        };
        if let Some(target) = ev.target {
            let valid = vm
                .arena
                .get(target)
                .map(|o| !o.invalidated)
                .unwrap_or(false);
            if valid {
                vm.call_method(Value::Object(target), &ev.name, ev.args)?;
                ran = true;
            }
        }
    }
    Ok(ran)
}

fn deliver_continuous(vm: &mut Vm) -> Result<bool, TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(false);
    };
    let handlers = h.borrow().continuous.clone();
    if handlers.is_empty() {
        return Ok(false);
    }
    // E-mote animations and KAG logic are authored at ~60fps; running the
    // continuous handlers on every uncapped render iteration multiplies their
    // cost by the refresh rate without changing visual output.
    {
        let tick_now = h.borrow().tick_ms();
        let mut hb = h.borrow_mut();
        if let Some(last) = hb.events.last_continuous_ms {
            if tick_now - last < 16 {
                return Ok(false);
            }
        }
        hb.events.last_continuous_ms = Some(tick_now);
    }
    let mut ran = false;
    for f in handlers {
        if h.borrow().events.exclusive_posted {
            break;
        }
        let tick = h.borrow().tick_ms();
        let r = vm.call_value(f.clone(), None, vec![Value::Integer(tick)]);
        match r {
            Ok(_) => ran = true,
            Err(e) => {
                if let Some(h2) = host_handle(vm) {
                    let mut hb = h2.borrow_mut();
                    hb.continuous.retain(|x| !same_closure(x, &f));
                }
                return Err(e);
            }
        }
    }
    Ok(ran)
}

fn same_closure(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        _ => false,
    }
}

/// Run one event delivery pass (`TVPDeliverAllEvents`).
pub fn deliver_all_events(vm: &mut Vm) -> Result<bool, TjsThrow> {
    let Some(h) = host_handle(vm) else {
        return Ok(false);
    };
    {
        let hb = h.borrow();
        if hb.event_disabled {
            return Ok(false);
        }
        if hb.events.queue.is_empty() && hb.continuous.is_empty() {
            return Ok(false);
        }
    }
    {
        let mut hb = h.borrow_mut();
        hb.events.to_process = hb.events.seq;
        hb.events.seq += 1;
        hb.events.interrupting = false;
        hb.events.exclusive_posted = false;
    }

    let mut ran = false;

    ran |= deliver_prio(vm, EPT_EXCLUSIVE)?;
    if h.borrow().events.exclusive_posted {
        return Ok(ran);
    }

    ran |= deliver_prio(vm, EPT_NORMAL)?;
    if h.borrow().events.exclusive_posted {
        return Ok(ran);
    }

    ran |= deliver_prio(vm, EPT_IDLE)?;
    if h.borrow().events.exclusive_posted {
        return Ok(ran);
    }

    ran |= deliver_continuous(vm)?;

    {
        let mut hb = h.borrow_mut();
        if hb.events.queue.is_empty() {
            hb.events.seq = 0;
        }
    }
    Ok(ran)
}
