//! TJS2 bytecode virtual machine.
//!
//! Object model:
//! * objects are `ScriptObject { meta, props, data: ObjectData }` in an arena;
//! * member lookup is a single algorithm (`resolve_member`): own props →
//!   (for class objects) `super_class`; (for instances) `meta` class object;
//!   native classes are ordinary class objects with `NativeMethod`/accessor
//!   slots, and script classes inherit from them through `super_class`;
//! * `this` member access (`LoadThisMember`) implements TJS2's `this-proxy`
//!   fallback: when the member is missing on `this`, look it up on `globals`;
//! * native instance state lives in `ObjectData::Native(NativeStore)` and is
//!   accessed through `Vm::native_state` / `native_state_mut`;
//! * locals are statically allocated frame slots and closures bind only `this`.

use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::arena::{Arena, ObjId};
use crate::bytecode::{
    BinOp, CallArgKind, ClassTemplate, FunctionProto, Program, PropertyTemplate, RegOp, UnOp,
};
use crate::error::TjsThrow;
use crate::fxhash::FxBuildHasher;
use crate::native::{
    ClassOps, NativeClassDef, NativeComponent, NativeMemberDef, NativeMemberKind, NativeMethodFn,
    NativeState, NativeStore,
};
use crate::object::{
    AccessorGetter, AccessorSetter, BoundKey, ClassData, FunctionCode, FunctionObject, ObjectData,
    PropMap, PropSlot, ScriptObject,
};
use crate::legacy::{self, LegacyContext, LegacyContextType};
use crate::ops;
use crate::value::Value;

mod call;
mod class;
mod interp;
mod member;
mod primitives;
mod property;

/// Host-provided storage callbacks used by `Dictionary.saveStruct` /
/// `loadStruct` and friends without pulling filesystem code into `tjs2`.
pub struct VmIo {
    pub read: Box<dyn Fn(&str) -> Option<Vec<u8>>>,
    /// Decode text storage using the host's text encoding rules and text
    /// stream mode (`oN` byte offset).
    pub read_text: Box<dyn Fn(&str, &str) -> Option<String>>,
    pub write: Box<dyn Fn(&str, &[u8]) -> Result<(), String>>,
    /// Write text storage (mode supports the original "z"/"c"/"o" flags).
    pub write_text: Box<dyn Fn(&str, &str, &str) -> Result<(), String>>,
    /// Read raw binary storage with binary stream mode (`oN` offset).
    pub read_bin: Box<dyn Fn(&str, &str) -> Option<Vec<u8>>>,
    /// Write raw binary storage with binary stream mode (`oN` update offset).
    pub write_bin: Box<dyn Fn(&str, &[u8], &str) -> Result<(), String>>,
}

/// VM-aware storage hooks used for virtual storage media (e.g. `var://`,
/// `lzfs://`). When installed they take precedence over `VmIo`.
pub struct StorageHooks {
    pub read_bin: Box<dyn Fn(&mut Vm, &str, &str) -> Option<Vec<u8>>>,
    pub read_text: Box<dyn Fn(&mut Vm, &str, &str) -> Option<String>>,
    pub write_bin: Box<dyn Fn(&mut Vm, &str, &[u8], &str) -> Result<(), String>>,
    pub write_text: Box<dyn Fn(&mut Vm, &str, &str, &str) -> Result<(), String>>,
}

/// One entry of the script call stack (used for exception traces and
/// Scripts.getTraceString). Stack-machine frames keep an Rc to their
/// prototype so pushing/popping costs no allocation.
#[derive(Clone)]
pub enum TraceFrame {
    Proto(Rc<FunctionProto>),
    Legacy(Rc<LegacyContext>),
    Name(String),
}

impl TraceFrame {
    pub fn name(&self) -> &str {
        match self {
            TraceFrame::Proto(p) => &p.name,
            TraceFrame::Legacy(c) => {
                if c.name.is_empty() {
                    &c.source_name
                } else {
                    &c.name
                }
            }
            TraceFrame::Name(s) => s,
        }
    }
}

impl std::fmt::Debug for TraceFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Rollback record for a member attached by
/// [`Vm::attach_native_class_members`].
#[derive(Clone)]
pub struct ClassMemberAttach {
    pub class_id: ObjId,
    pub name: String,
    pub previous: Option<PropSlot>,
}

/// One cached compiled eval/expression program. The entry function index
/// points into `Vm::program.functions`; sources containing preprocessor
/// directives (`@`) are never cached so PP state changes stay observable.
struct EvalCacheEntry {
    src: String,
    result_needed: bool,
    is_expr: bool,
    entry: u32,
}

fn eval_cache_hash(src: &str, result_needed: bool, is_expr: bool) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in src.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= (result_needed as u64) | ((is_expr as u64) << 1);
    h.wrapping_mul(0x0000_0100_0000_01b3)
}

pub struct Vm {
    pub arena: Arena<ScriptObject>,
    pub globals: ObjId,
    pub program: Program,
    /// Registered native class objects keyed by class name.
    pub native_classes: HashMap<&'static str, ObjId>,
    /// Opaque host state (e.g. the krkr runtime engine).
    pub host: Option<Box<dyn NativeState>>,
    /// Per-VM extension state owned by plugins/modules (dropped with the VM).
    extensions: HashMap<TypeId, Box<dyn Any>>,
    /// Host storage callbacks (structured storage).
    pub io: Option<VmIo>,
    /// VM-aware storage hooks for virtual media (var://, lzfs://).
    pub storage_hooks: Option<StorageHooks>,
    /// Stack of executing `this` objects (for TJS2 this-proxy semantics when
    /// calling native members through a class object reference).
    pub current_this: Vec<ObjId>,
    /// Names of functions currently executing (for Scripts.getTraceString).
    pub trace_stack: Vec<TraceFrame>,
    /// Objects whose "missing" hook is enabled (Scripts.setCallMissing).
    pub call_missing: HashSet<ObjId, FxBuildHasher>,
    /// Re-entrancy guard for missing member dispatch.
    pub missing_busy: HashSet<ObjId, FxBuildHasher>,
    /// Most recent RegExp object that ran `test`/`exec` (original LastRegExp).
    pub last_regexp: Option<ObjId>,
    /// Out-argument writes requested by the native call currently executing
    /// (`*param[i] = ...` in the reference engine).
    native_out_writes: Vec<(usize, Value)>,
    /// True while a native call invoked with its result discarded is running
    /// (reference `FuncCall` with `result == NULL`).
    native_result_discarded: bool,
    /// Shared this-proxy object used by legacy register-machine frames (ra[-2]).
    pub(crate) legacy_proxy: Option<ObjId>,
    /// Instances currently running legacy class-context prologue code
    /// (`ctClass` contexts). Reference TJS2 has copied no class members onto
    /// `objthis` yet at this stage, so this-proxy lookups only see own props.
    pub(crate) legacy_class_init_insts: Vec<ObjId>,
    /// Names marked with TJS_HIDDENMEMBER (skipped by Scripts.getObjectKeys /
    /// foreach / struct comparison, still counted by getObjectCount).
    hidden_props: HashSet<(ObjId, String), FxBuildHasher>,
    /// Members whose script-side assignment is ignored (custom dispatch
    /// PropSet-swallow semantics, e.g. PackinOne's Scripts.loadDataPack).
    sticky_props: HashSet<(ObjId, String), FxBuildHasher>,
    /// Recycled stack-machine frames (locals/stack buffers) to avoid heap
    /// allocation on every call.
    frame_pool: Vec<Frame>,
    /// Recycled argument vectors for calls.
    pub(crate) arg_pool: Vec<Vec<Value>>,
    /// Recycled legacy out-argument slot lists.
    pub(crate) legacy_slot_pool: Vec<Vec<Option<i32>>>,
    /// Recycled register buffers for legacy bytecode frames.
    pub(crate) legacy_reg_pool: Vec<Vec<Value>>,
    /// Last `this` seen for each legacy context (keyed by `Rc` pointer), used
    /// to resolve free identifiers through the definition-context chain.
    pub(crate) legacy_ctx_this: HashMap<usize, ObjId>,
    /// Active legacy execution contexts (innermost last).
    pub(crate) legacy_ctx_stack: Vec<std::rc::Rc<crate::legacy::LegacyContext>>,
    /// When > 0, dictionary `this` lookups fall back to the global object.
    /// Used while running `finalize` callbacks (engine-internal invalidation).
    pub(crate) dict_global_fallback: u32,
    /// Preprocessor variables (`tTJS::PPValues`) of this script engine.
    pp_vars: crate::preprocess::PpVars,
    /// Bounded cache of compiled `eval` / `Scripts.eval` programs.
    eval_cache: HashMap<u64, Vec<EvalCacheEntry>, FxBuildHasher>,
    eval_cache_len: usize,
}

struct Frame {
    pc: usize,
    /// Unified register file: locals occupy 0..local_count, operand stack
    /// temporaries live above them (slot N -> register local_count + N).
    regs: Vec<Value>,
    this_obj: Option<ObjId>,
    /// super target for code running in this frame (primary base of the
    /// enclosing class); inherited by nested closures.
    super_class: Option<ObjId>,
    try_stack: Vec<usize>,
    /// Complete argument list this frame was invoked with (only retained when
    /// the function can observe it via ... forwarding / * rest params).
    call_args: Vec<Value>,
    /// Base index for unnamed * rest arguments of the invoking function.
    unnamed_rest_base: u32,
    /// Closure object currently executing (for shared nested function
    /// declaration objects).
    closure_self: Option<ObjId>,
}

impl Default for Frame {
    fn default() -> Self {
        Frame {
            pc: 0,
            regs: Vec::new(),
            this_obj: None,
            super_class: None,
            try_stack: Vec::new(),
            call_args: Vec::new(),
            unnamed_rest_base: 0,
            closure_self: None,
        }
    }
}

/// Copy native out-argument writes back to caller local registers recorded by
/// the compiler for this call instruction.
fn apply_out_writes(
    proto: &FunctionProto,
    pc: u32,
    regs: &mut [Value],
    writes: Vec<(usize, Value)>,
) {
    if writes.is_empty() {
        return;
    }
    let Some(slots) = proto.out_calls.get(&pc) else {
        return;
    };
    for (arg_idx, val) in writes {
        if let Some(&(_, slot)) = slots.iter().find(|(ai, _)| *ai == arg_idx as u32) {
            if let Some(local) = regs.get_mut(slot as usize) {
                *local = val;
            }
        }
    }
}

fn index_to_usize(v: &Value) -> Option<usize> {
    match v {
        Value::Integer(i) if *i >= 0 => Some(*i as usize),
        Value::Real(r) if *r >= 0.0 && r.fract() == 0.0 && *r < usize::MAX as f64 => {
            Some(*r as usize)
        }
        _ => None,
    }
}

/// `TJS_atoi`: parse the leading decimal digits of a member name.
pub(crate) fn octet_atoi(s: &str) -> i64 {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut sign = 1i64;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        if bytes[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let mut n: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((bytes[i] - b'0') as i64);
        i += 1;
    }
    sign * n
}

/// State of the reference `tTJSSimpleGetSetProperty` value holder passed
/// to the `missing` hook (supports default PropGet/PropSet with NULL name).
pub(crate) struct SimplePropState {
    pub value: Value,
}
impl NativeState for SimplePropState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = self.value {
            out.push(id);
        }
    }
}
static SIMPLE_PROP_CLASS: NativeClassDef = NativeClassDef {
    name: "_SimpleGetSetProperty",
    base: None,
    make_state: None,
    construct: None,
    finalize: None,
    ops: &ClassOps::EMPTY,
    members: &[],
};

/// Value of a TJS2 `Property` object (reference `ctProperty` context or
/// `tTJSNativeClassProperty`): a getter/setter pair plus an optional bound
/// `ObjThis`. Raw member access (`&obj.prop`) yields one of these; normal
/// member access transparently invokes the getter, and `*prop` / `*prop = v`
/// invoke the getter/setter.
#[derive(Clone, Copy)]
pub(crate) struct PropertyObjectState {
    pub get: Option<AccessorGetter>,
    pub set: Option<AccessorSetter>,
    pub this_obj: Option<ObjId>,
    pub canonical: Option<ObjId>,
}

impl NativeState for PropertyObjectState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(AccessorGetter::Script(id)) = self.get {
            out.push(id);
        }
        if let Some(AccessorSetter::Script(id)) = self.set {
            out.push(id);
        }
        if let Some(t) = self.this_obj {
            out.push(t);
        }
        if let Some(c) = self.canonical {
            out.push(c);
        }
    }
}

static PROPERTY_OBJ_CLASS: NativeClassDef = NativeClassDef {
    name: "Property",
    base: None,
    make_state: None,
    construct: None,
    finalize: None,
    ops: &ClassOps::EMPTY,
    members: &[],
};

#[derive(Clone)]
pub(crate) struct MemberHit {
    pub(crate) slot: PropSlot,
    pub(crate) from_class: bool,
}

/// True when `id` (slot index + generation) is set in the dense GC mark table.
#[inline]
fn gc_marked(marks: &[u32], id: ObjId) -> bool {
    let i = id.index as usize;
    i < marks.len() && marks[i] == id.generation
}

/// Queue `id` for marking unless it is already marked.
#[inline]
fn gc_push(work: &mut Vec<ObjId>, marks: &[u32], id: ObjId) {
    if !gc_marked(marks, id) {
        work.push(id);
    }
}

impl Vm {
    pub fn new(program: Program) -> Self {
        let mut arena = Arena::new();
        let globals = arena.alloc(ScriptObject::plain());
        let mut vm = Vm {
            arena,
            globals,
            program,
            native_classes: HashMap::new(),
            host: None,
            extensions: HashMap::new(),
            io: None,
            storage_hooks: None,
            current_this: Vec::new(),
            trace_stack: Vec::new(),
            call_missing: HashSet::with_hasher(FxBuildHasher::default()),
            missing_busy: HashSet::with_hasher(FxBuildHasher::default()),
            last_regexp: None,
            native_out_writes: Vec::new(),
            native_result_discarded: false,
            legacy_proxy: None,
            legacy_class_init_insts: Vec::new(),
            hidden_props: HashSet::with_hasher(FxBuildHasher::default()),
            sticky_props: HashSet::with_hasher(FxBuildHasher::default()),
            frame_pool: Vec::new(),
            arg_pool: Vec::new(),
            legacy_slot_pool: Vec::new(),
            legacy_reg_pool: Vec::new(),
            legacy_ctx_this: HashMap::new(),
            legacy_ctx_stack: Vec::new(),
            dict_global_fallback: 0,
            pp_vars: crate::preprocess::PpVars::default(),
            eval_cache: HashMap::with_hasher(FxBuildHasher::default()),
            eval_cache_len: 0,
        };
        crate::builtins::install(&mut vm);
        let g = vm.globals;
        vm.put_prop(g, "global", Value::Object(g));
        vm
    }

    pub fn set_host<T: NativeState>(&mut self, host: T) {
        self.host = Some(Box::new(host));
    }

    pub fn host<T: NativeState>(&self) -> Option<&T> {
        let raw: &dyn NativeState = self.host.as_deref()?;
        let any: &dyn Any = raw;
        any.downcast_ref::<T>()
    }

    pub fn host_mut<T: NativeState>(&mut self) -> Option<&mut T> {
        let raw: &mut dyn NativeState = self.host.as_deref_mut()?;
        let any: &mut dyn Any = raw;
        any.downcast_mut::<T>()
    }

    pub fn extension<T: 'static>(&self) -> Option<&T> {
        self.extensions.get(&TypeId::of::<T>())?.downcast_ref()
    }

    pub fn extension_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.extensions
            .get_mut(&TypeId::of::<T>())?
            .downcast_mut()
    }

    pub fn extension_or_insert_with<T: 'static>(&mut self, f: impl FnOnce() -> T) -> &mut T {
        self.extensions
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(f()))
            .downcast_mut()
            .expect("VM extension type mismatch")
    }

    pub fn set_io(&mut self, io: VmIo) {
        self.io = Some(io);
    }

    /// Install VM-aware storage hooks for virtual media (tried before `io`).
    pub fn set_storage_hooks(&mut self, hooks: StorageHooks) {
        self.storage_hooks = Some(hooks);
    }

    fn with_storage_hooks<R>(&mut self, f: impl FnOnce(&mut Vm, &StorageHooks) -> R) -> Option<R> {
        let hooks = self.storage_hooks.take()?;
        let r = f(self, &hooks);
        self.storage_hooks = Some(hooks);
        Some(r)
    }

    /// Evaluate the dictionary structured storage text into `this` (used by
    /// `Dictionary.loadStruct`).
    pub fn io_read(&mut self, name: &str) -> Option<Vec<u8>> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.read_bin)(vm, name, "")) {
            return r;
        }
        self.io.as_ref().and_then(|io| (io.read)(name))
    }

    pub fn io_read_text(&mut self, name: &str, mode: &str) -> Option<String> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.read_text)(vm, name, mode)) {
            return r;
        }
        self.io.as_ref().and_then(|io| (io.read_text)(name, mode))
    }

    pub fn io_write(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.write_bin)(vm, name, data, "")) {
            return r;
        }
        match &self.io {
            Some(io) => (io.write)(name, data),
            None => Err("no storage io configured".to_string()),
        }
    }

    pub fn io_write_text(&mut self, name: &str, text: &str, mode: &str) -> Result<(), String> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.write_text)(vm, name, text, mode)) {
            return r;
        }
        match &self.io {
            Some(io) => (io.write_text)(name, text, mode),
            None => Err("no storage io configured".to_string()),
        }
    }

    pub fn set_out_param(&mut self, index: usize, value: Value) {
        self.native_out_writes.push((index, value));
    }

    /// Whether the native call currently executing was invoked with its
    /// result discarded (reference `FuncCall` with a NULL result pointer).
    pub fn native_result_discarded(&self) -> bool {
        self.native_result_discarded
    }

    pub fn io_read_bin(&mut self, name: &str, mode: &str) -> Option<Vec<u8>> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.read_bin)(vm, name, mode)) {
            return r;
        }
        self.io.as_ref().and_then(|io| (io.read_bin)(name, mode))
    }

    pub fn io_write_bin(&mut self, name: &str, data: &[u8], mode: &str) -> Result<(), String> {
        if let Some(r) = self.with_storage_hooks(|vm, h| (h.write_bin)(vm, name, data, mode)) {
            return r;
        }
        match &self.io {
            Some(io) => (io.write_bin)(name, data, mode),
            None => Err("no storage io configured".to_string()),
        }
    }

    pub fn alloc_obj(&mut self, obj: ScriptObject) -> ObjId {
        self.arena.alloc(obj)
    }

    /// True when no script function is currently executing on the VM stack.
    pub fn can_collect_gc(&self) -> bool {
        self.trace_stack.is_empty() && self.current_this.is_empty()
    }

    /// Mark-and-sweep collection of unreachable arena objects.
    /// (Marked set is a dense generation table indexed by arena slot.)
    ///
    /// `extra_roots` must contain every object referenced from engine state
    /// outside the VM (host lists, pending events, native state tracers).
    /// Returns the number of collected objects.
    pub fn collect_garbage(&mut self, extra_roots: &[ObjId]) -> usize {
        if !self.can_collect_gc() {
            return 0;
        }
        let mut marks: Vec<u32> = vec![0u32; self.arena.slot_count()];
        let mut work: Vec<ObjId> = Vec::with_capacity(self.arena.len());
        work.push(self.globals);
        work.extend(self.native_classes.values().copied());
        work.extend_from_slice(&self.current_this);
        work.extend(self.call_missing.iter().copied());
        work.extend(self.missing_busy.iter().copied());
        work.extend(self.native_out_writes.iter().filter_map(|(_, v)| match v {
            Value::Object(id) => Some(*id),
            _ => None,
        }));
        if let Some(id) = self.last_regexp {
            work.push(id);
        }
        if let Some(id) = self.legacy_proxy {
            work.push(id);
        }
        work.extend_from_slice(extra_roots);

        while let Some(id) = work.pop() {
            if gc_marked(&marks, id) {
                continue;
            }
            let Some(o) = self.arena.get(id) else {
                continue;
            };
            marks[id.index as usize] = id.generation;
            if let Some(meta) = o.meta {
                gc_push(&mut work, &marks, meta);
            }
            for slot in o.props.values() {
                match slot {
                    PropSlot::Data(v) => {
                        if let Value::Object(id) = v {
                            gc_push(&mut work, &marks, *id);
                        }
                    }
                    PropSlot::Accessor { get, set, .. } => {
                        if let Some(AccessorGetter::Script(g)) = get {
                            gc_push(&mut work, &marks, *g);
                        }
                        if let Some(AccessorSetter::Script(s)) = set {
                            gc_push(&mut work, &marks, *s);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(cache) = &o.bound {
                for (_, v) in cache.iter() {
                    if let Value::Object(id) = v {
                        gc_push(&mut work, &marks, *id);
                    }
                }
            }
            match &o.data {
                ObjectData::Closure(fo) => {
                    if let Some(t) = fo.this_obj {
                        gc_push(&mut work, &marks, t);
                    }
                    if let Some(s) = fo.super_class {
                        gc_push(&mut work, &marks, s);
                    }
                    if let Some(c) = fo.canonical {
                        gc_push(&mut work, &marks, c);
                    }
                    if let FunctionCode::Legacy(ctx) = &fo.code {
                        ctx.gc_children(&mut work);
                    }
                }
                ObjectData::Class(cd) => {
                    if let Some(t) = cd.this_obj {
                        gc_push(&mut work, &marks, t);
                    }
                    if let Some(c) = cd.canonical {
                        gc_push(&mut work, &marks, c);
                    }
                    for &b in cd.bases.iter() {
                        gc_push(&mut work, &marks, b);
                    }
                    if let Some(b) = cd.base_init {
                        gc_push(&mut work, &marks, b);
                    }
                    if let Some(init) = cd.init {
                        gc_push(&mut work, &marks, init);
                    }
                    if let Some(ctor) = &cd.ctor {
                        if let Some(t) = ctor.this_obj {
                            gc_push(&mut work, &marks, t);
                        }
                        if let Some(s) = ctor.super_class {
                            gc_push(&mut work, &marks, s);
                        }
                        if let Some(c) = ctor.canonical {
                            gc_push(&mut work, &marks, c);
                        }
                        if let FunctionCode::Legacy(ctx) = &ctor.code {
                            ctx.gc_children(&mut work);
                        }
                    }
                }
                ObjectData::NativeFunction { this_obj, .. } => {
                    if let Some(t) = this_obj {
                        gc_push(&mut work, &marks, *t);
                    }
                }
                ObjectData::Native(store) => {
                    store.gc_children(&mut work);
                }
                ObjectData::SelfBound(t) => {
                    gc_push(&mut work, &marks, *t);
                }
                ObjectData::None => {}
            }
        }

        let dead: Vec<ObjId> = self
            .arena
            .iter()
            .filter(|(id, _)| !gc_marked(&marks, *id))
            .map(|(id, _)| id)
            .collect();
        let n = dead.len();
        // Reference GC calls BeforeDestruction -> Finalize on unreachable
        // objects; run native instance finalizers so engine resources (audio
        // voices, host caches, GPU handles) are released before sweeping.
        for id in &dead {
            let finalizers: Vec<fn(&mut Vm, ObjId)> = match self.arena.get(*id) {
                Some(o) => match &o.data {
                    ObjectData::Native(store) => store
                        .components
                        .iter()
                        .filter_map(|c| c.class.finalize)
                        .collect(),
                    _ => Vec::new(),
                },
                None => Vec::new(),
            };
            for f in finalizers {
                f(self, *id);
            }
        }
        for id in dead {
            self.arena.remove(id);
        }
        self.arena.compact();
        if let Some(id) = self.last_regexp {
            if !gc_marked(&marks, id) {
                self.last_regexp = None;
            }
        }
        self.call_missing.retain(|id| gc_marked(&marks, *id));
        self.missing_busy.retain(|id| gc_marked(&marks, *id));
        self.hidden_props.retain(|(id, _)| gc_marked(&marks, *id));
        n
    }

    pub fn put_prop(&mut self, id: ObjId, name: &str, val: Value) {
        if let Some(o) = self.arena.get_mut(id) {
            o.props.insert(name.to_string(), PropSlot::Data(val));
        }
    }

    pub fn put_global(&mut self, name: &str, val: Value) {
        let g = self.globals;
        self.put_prop(g, name, val);
    }

    /// Remove a global property (plugin/global object unregistration).
    pub fn remove_global(&mut self, name: &str) -> bool {
        let g = self.globals;
        self.arena
            .get_mut(g)
            .map(|o| o.props.remove(name).is_some())
            .unwrap_or(false)
    }

    pub fn make_native_fn(&mut self, func: NativeMethodFn) -> Value {
        let id = self.alloc_obj(ScriptObject::native_function(func, None));
        Value::Object(id)
    }

    /// Create an instance of a native class with the given state component.
    pub fn new_native_instance(
        &mut self,
        def: &'static NativeClassDef,
        state: Box<dyn NativeState>,
    ) -> Result<ObjId, TjsThrow> {
        let class_id = self.ensure_native_class(def)?;
        // Attach native components for the whole native base chain, root first.
        let mut chain: Vec<&'static NativeClassDef> = Vec::new();
        let mut cur = Some(def);
        while let Some(d) = cur {
            chain.push(d);
            cur = d.base;
        }
        chain.reverse();
        let mut store = NativeStore::new();
        let mut maybe_state = Some(state);
        for d in chain {
            let comp_state = if core::ptr::eq(d, def) {
                match maybe_state.take() {
                    Some(s) => s,
                    None => continue,
                }
            } else if let Some(mk) = d.make_state {
                mk()
            } else {
                continue;
            };
            store.components.push(crate::native::NativeComponent {
                class: d,
                state: comp_state,
            });
        }
        Ok(self.alloc_obj(ScriptObject {
            meta: Some(class_id),
            props: PropMap::default(),
            data: ObjectData::Native(store),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }))
    }

    /// Compile `src` in this VM's script-engine context (`tTJS::Compile`),
    /// sharing its persistent preprocessor variables with other scripts.
    pub fn compile_source(&mut self, src: &str) -> Result<Program, crate::CompileError> {
        crate::compiler::compile_pp(src, &mut self.pp_vars)
    }

    /// Compile an expression in this VM's script-engine context.
    pub fn compile_expression_source(
        &mut self,
        src: &str,
        result_needed: bool,
    ) -> Result<Program, crate::CompileError> {
        crate::compiler::compile_expression_pp(src, result_needed, &mut self.pp_vars)
    }

    /// Compile and run `src` in the existing global context (TJS `eval` /
    /// `Scripts.exec` semantics).
    pub fn eval_source(&mut self, src: &str) -> Result<Value, TjsThrow> {
        self.eval_source_with_this(src, None)
    }

    /// Like [`eval_source`] but evaluates with the given `this` object
    /// (`Scripts.eval(code, ..., context)`).
    pub fn eval_source_with_this(
        &mut self,
        src: &str,
        this_obj: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        if let Some(entry) = self.cached_program_entry(src, false, false) {
            return self.invoke_program_entry(entry, this_obj);
        }
        let program = self
            .compile_source(src)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
        let entry = self.register_program(program)?;
        self.cache_program_entry(src, false, false, entry);
        self.invoke_program_entry(entry, this_obj)
    }

    /// Evaluate `src` as a TJS2 expression in `this_obj`'s context, returning
    /// the expression's value (original `TVPExecuteExpression`).
    pub fn eval_expression_with_this(
        &mut self,
        src: &str,
        this_obj: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        self.eval_expression_with_this_mode(src, this_obj, true)
    }

    /// Like [`eval_expression_with_this`] but mirrors `TVPExecuteExpression`
    /// when the caller discards the result: expression mode still appends the
    /// trailing `;`, but no `return` token is prepended, so statements such
    /// as `var` and `function` declarations are accepted and the call yields
    /// void.
    pub fn eval_expression_with_this_mode(
        &mut self,
        src: &str,
        this_obj: Option<ObjId>,
        result_needed: bool,
    ) -> Result<Value, TjsThrow> {
        if let Some(entry) = self.cached_program_entry(src, result_needed, true) {
            let v = self.invoke_program_entry(entry, this_obj)?;
            return Ok(if result_needed { v } else { Value::Void });
        }
        let program = match self.compile_expression_source(src, result_needed) {
            Ok(p) => p,
            Err(e) => return Err(TjsThrow::error(e.to_string())),
        };
        let entry = self.register_program(program)?;
        self.cache_program_entry(src, result_needed, true, entry);
        let v = self.invoke_program_entry(entry, this_obj)?;
        Ok(if result_needed { v } else { Value::Void })
    }

    fn cached_program_entry(&self, src: &str, result_needed: bool, is_expr: bool) -> Option<u32> {
        if src.as_bytes().contains(&b'@') {
            return None;
        }
        let bucket = self.eval_cache.get(&eval_cache_hash(src, result_needed, is_expr))?;
        bucket
            .iter()
            .find(|e| {
                e.is_expr == is_expr && e.result_needed == result_needed && e.src == src
            })
            .map(|e| e.entry)
    }

    fn cache_program_entry(&mut self, src: &str, result_needed: bool, is_expr: bool, entry: u32) {
        if src.as_bytes().contains(&b'@') {
            return;
        }
        if self.eval_cache_len >= 1024 {
            self.eval_cache.clear();
            self.eval_cache_len = 0;
        }
        let h = eval_cache_hash(src, result_needed, is_expr);
        let bucket = self.eval_cache.entry(h).or_default();
        if !bucket
            .iter()
            .any(|e| e.is_expr == is_expr && e.result_needed == result_needed && e.src == src)
        {
            bucket.push(EvalCacheEntry {
                src: src.to_string(),
                result_needed,
                is_expr,
                entry,
            });
            self.eval_cache_len += 1;
        }
    }

    fn invoke_program_entry(&mut self, entry_idx: u32, this_obj: Option<ObjId>) -> Result<Value, TjsThrow> {
        let entry = self
            .program
            .function(entry_idx)
            .ok_or_else(|| TjsThrow::error("internal error: missing entry function"))?;
        let globals = self.globals;
        self.invoke(&entry, Some(this_obj.unwrap_or(globals)), None, Vec::new(), None)
    }

    /// Run another compiled program in this VM, sharing the global object.
    pub fn execute_program(&mut self, program: Program) -> Result<Value, TjsThrow> {
        self.execute_program_with_this(program, None)
    }

    pub fn execute_program_with_this(
        &mut self,
        program: Program,
        this_obj: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let entry_idx = self.register_program(program)?;
        self.invoke_program_entry(entry_idx, this_obj)
    }

    fn register_program(&mut self, program: Program) -> Result<u32, TjsThrow> {
        let fn_base = self.program.functions.len() as u32;
        let cls_base = self.program.classes.len() as u32;
        for f in &program.functions {
            let mut reg = f.reg.clone();
            for ins in &mut reg.code {
                match ins.op {
                    RegOp::MakeClosure => ins.imm += fn_base,
                    RegOp::MakeClass | RegOp::MakeClassDeferred => ins.imm += cls_base,
                    RegOp::DefineProperty => {
                        if let Some(def) = reg.prop_defs.get_mut(ins.imm as usize) {
                            if let Some(i) = &mut def.getter {
                                *i += fn_base;
                            }
                            if let Some(i) = &mut def.setter {
                                *i += fn_base;
                            }
                        }
                    }
                    _ => {}
                }
            }
            self.program.functions.push(Rc::new(FunctionProto {
                name: f.name.clone(),
                params: f.params.clone(),
                collapse_param: f.collapse_param,
                unnamed_rest_base: f.unnamed_rest_base,
                local_count: f.local_count,
                reg,
                handlers: f.handlers.clone(),
                out_calls: f.out_calls.clone(),
                nested_decls: f
                    .nested_decls
                    .iter()
                    .map(|(n, i)| (n.clone(), *i + fn_base))
                    .collect(),
                nested_props: f
                    .nested_props
                    .iter()
                    .map(|p| PropertyTemplate {
                        name: p.name.clone(),
                        getter: p.getter.map(|i| i + fn_base),
                        setter: p.setter.map(|i| i + fn_base),
                    })
                    .collect(),
            }));
        }
        for mut c in program.classes {
            for (_, fi) in &mut c.methods {
                *fi += fn_base;
            }
            for p in &mut c.properties {
                if let Some(i) = &mut p.getter {
                    *i += fn_base;
                }
                if let Some(i) = &mut p.setter {
                    *i += fn_base;
                }
            }
            if let Some(i) = &mut c.base_init {
                *i += fn_base;
            }
            if let Some(i) = &mut c.init {
                *i += fn_base;
            }
            if let Some(i) = &mut c.ctor {
                *i += fn_base;
            }
            self.program.classes.push(c);
        }
        Ok(fn_base + program.entry)
    }

    /// Read a global property value (convenience for hosts / tests).
    pub fn get_global(&mut self, name: &str) -> Value {
        self.get_prop_value(&Value::Object(self.globals), name)
            .unwrap_or(Value::Void)
    }

    /// Read `obj.<name>` from a host / native method.
    pub fn get_property(&mut self, obj: ObjId, name: &str) -> Result<Value, TjsThrow> {
        self.get_prop_value(&Value::Object(obj), name)
    }

    /// Write `obj.<name>` from a host / native method.
    pub fn set_property(&mut self, obj: ObjId, name: &str, val: Value) -> Result<(), TjsThrow> {
        self.set_prop_value(&Value::Object(obj), name, val)
    }

    /// Invoke `callee` (a function value) with the given `this` and arguments.
    pub fn invoke_value(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        self.call_value(callee, this, args)
    }

    /// Call `obj.<name>(args...)` if the member is present, else return void.
    pub fn invoke_member(
        &mut self,
        obj: ObjId,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        if let Some(hit) = self.resolve_member(obj, name)? {
            let f = self.member_get(obj, hit)?;
            if !matches!(f, Value::Void) {
                return self.call_value(f, Some(obj), args);
            }
        }
        Ok(Value::Void)
    }

    pub fn has_member(&mut self, obj: ObjId, name: &str) -> Result<bool, TjsThrow> {
        Ok(self.resolve_member(obj, name)?.is_some())
    }

    // ---- native classes / state ------------------------------------------

    /// Register a native class: build its class object, make it reachable as
    /// a global of the same name, and return the class object id.
    pub fn register_native_class(&mut self, def: &'static NativeClassDef) -> Result<ObjId, TjsThrow> {
        let id = self.ensure_native_class(def)?;
        let g = self.globals;
        self.put_prop(g, def.name, Value::Object(id));
        Ok(id)
    }

    /// Build (or fetch) a native class object without installing a global
    /// binding. Used for nested classes such as `Motion.Player`.
    pub fn create_native_class_object(&mut self, def: &'static NativeClassDef) -> Result<ObjId, TjsThrow> {
        self.ensure_native_class(def)
    }

    /// Unregister a native class: remove its global binding and forget the
    /// cached class object so a later registration builds a fresh one.
    pub fn unregister_native_class(&mut self, name: &str) -> bool {
        let removed_global = self.remove_global(name);
        let removed_class = self.native_classes.remove(name).is_some();
        removed_global || removed_class
    }

    pub(crate) fn ensure_native_class(
        &mut self,
        def: &'static NativeClassDef,
    ) -> Result<ObjId, TjsThrow> {
        if let Some(&id) = self.native_classes.get(def.name) {
            return Ok(id);
        }
        let base_id = match def.base {
            Some(b) => Some(self.ensure_native_class(b)?),
            None => None,
        };
        let mut props: PropMap = PropMap::default();
        for m in def.members {
            match m.kind {
                NativeMemberKind::Method(_) => {
                    props.insert(m.name.to_string(), PropSlot::NativeMethod(m));
                }
                NativeMemberKind::Property { get, set } => {
                    let get = get.map(AccessorGetter::Native);
                    let set = set.map(AccessorSetter::Native);
                    let is_static = m.flags.is_static;
                    match props.get_mut(m.name) {
                        Some(PropSlot::Accessor {
                            get: g,
                            set: s,
                            is_static: st,
                        }) => {
                            if get.is_some() {
                                *g = get;
                            }
                            if set.is_some() {
                                *s = set;
                            }
                            *st = *st || is_static;
                        }
                        _ => {
                            props.insert(
                                m.name.to_string(),
                                PropSlot::Accessor {
                                    get,
                                    set,
                                    is_static,
                                },
                            );
                        }
                    }
                }
            }
        }
        if def.construct.is_some() {
            props
                .entry(def.name.to_string())
                .or_insert(PropSlot::NativeCtor(def));
        }
        let cd = ClassData {
            name: def.name.to_string(),
            bases: base_id.into_iter().collect(),
            base_init: None,
            bases_resolved: true,
            bases_resolving: false,
            ctor: None,
            init: None,
            fields: Vec::new(),
            native: Some(def),
            ops: def.ops,
            this_obj: None,
            canonical: None,
        };
        let id = self.alloc_obj(ScriptObject {
            meta: None,
            props,
            data: ObjectData::Class(Box::new(cd)),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        });
        self.native_classes.insert(def.name, id);
        Ok(id)
    }

    /// Attach an additional native state component to an existing native
    /// instance (mirrors a second `ClassInstances[ClassID]` slot).
    pub fn attach_native_component(
        &mut self,
        obj: ObjId,
        class: &'static NativeClassDef,
        state: Box<dyn NativeState>,
    ) -> Result<(), TjsThrow> {
        let obj = self.deref_self_bound(obj);
        let o = self
            .arena
            .get_mut(obj)
            .ok_or_else(|| TjsThrow::error("dangling object handle"))?;
        if let ObjectData::Native(store) = &mut o.data {
            store
                .components
                .push(crate::native::NativeComponent { class, state });
            Ok(())
        } else {
            Err(TjsThrow::error("object has no native state"))
        }
    }

    /// Attach native methods/properties to an already-registered native class
    /// object (the original `NCB_ATTACH_CLASS_WITH_HOOK` plugin mechanism).
    /// Returns one rollback record per member name with the previous slot.
    pub fn attach_native_class_members(
        &mut self,
        class_name: &str,
        members: &'static [NativeMemberDef],
    ) -> Result<Vec<ClassMemberAttach>, TjsThrow> {
        let class_id = self
            .native_classes
            .get(class_name)
            .copied()
            .ok_or_else(|| TjsThrow::error(format!("Class {} is not registered", class_name)))?;
        if !self.is_class_object(class_id) {
            return Err(TjsThrow::error(format!(
                "Class {} is not a class object",
                class_name
            )));
        }
        let mut saved: Vec<ClassMemberAttach> = Vec::new();
        for m in members {
            if !saved.iter().any(|s| s.name == m.name) {
                let previous = self
                    .arena
                    .get(class_id)
                    .and_then(|o| o.props.get(m.name).cloned());
                saved.push(ClassMemberAttach {
                    class_id,
                    name: m.name.to_string(),
                    previous,
                });
            }
            let kind = m.kind;
            let Some(o) = self.arena.get_mut(class_id) else {
                continue;
            };
            match kind {
                NativeMemberKind::Method(_) => {
                    o.props
                        .insert(m.name.to_string(), PropSlot::NativeMethod(m));
                }
                NativeMemberKind::Property { get, set } => {
                    let is_static = m.flags.is_static;
                    let get = get.map(AccessorGetter::Native);
                    let set = set.map(AccessorSetter::Native);
                    match o.props.get_mut(m.name) {
                        Some(PropSlot::Accessor {
                            get: g,
                            set: s,
                            is_static: st,
                        }) => {
                            if get.is_some() {
                                *g = get;
                            }
                            if set.is_some() {
                                *s = set;
                            }
                            *st = *st || is_static;
                        }
                        _ => {
                            o.props.insert(
                                m.name.to_string(),
                                PropSlot::Accessor {
                                    get,
                                    set,
                                    is_static,
                                },
                            );
                        }
                    }
                }
            }
        }
        self.clear_bound_caches();
        Ok(saved)
    }

    /// Undo one record returned by [`Vm::attach_native_class_members`].
    pub fn detach_native_class_member(&mut self, att: &ClassMemberAttach) {
        if let Some(o) = self.arena.get_mut(att.class_id) {
            match &att.previous {
                Some(slot) => {
                    o.props.insert(att.name.clone(), slot.clone());
                }
                None => {
                    o.props.remove(&att.name);
                }
            }
        }
        self.clear_bound_caches();
    }

    fn clear_bound_caches(&mut self) {
        let ids: Vec<ObjId> = self.arena.iter().map(|(id, _)| id).collect();
        for id in ids {
            if let Some(o) = self.arena.get_mut(id) {
                o.bound = None;
            }
        }
    }

    pub fn array_items(&self, id: ObjId) -> Option<Vec<Value>> {
        let o = self.arena.get(id)?;
        match &o.data {
            ObjectData::Native(store) => store
                .find::<crate::array::ArrayState>()
                .map(|s| s.items.clone()),
            _ => None,
        }
    }

    #[inline]
    fn array_len_of(&self, id: ObjId) -> Option<usize> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .find::<crate::array::ArrayState>()
                .map(|s| s.items.len()),
            _ => None,
        }
    }

    #[inline]
    fn array_get_exact(&self, id: ObjId, i: usize) -> Option<Value> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .find::<crate::array::ArrayState>()
                .and_then(|s| s.items.get(i).cloned()),
            _ => None,
        }
    }

    /// Access the native state of type `T` attached to `this`.
    pub fn native_state<T: NativeState>(&self, this: ObjId) -> Result<&T, TjsThrow> {
        // Self-bound references (e.g. `Layer.font`) stand for the target
        // object; native state always lives on the target.
        let this = self.deref_self_bound(this);
        let o = self
            .arena
            .get(this)
            .ok_or_else(|| TjsThrow::error("dangling object handle"))?;
        match &o.data {
            ObjectData::Native(store) => store
                .find::<T>()
                .ok_or_else(|| TjsThrow::error("native instance type mismatch")),
            _ => {
                Err(TjsThrow::error("object has no native state"))
            }
        }
    }

    pub fn native_state_mut<T: NativeState>(&mut self, this: ObjId) -> Result<&mut T, TjsThrow> {
        let this = self.deref_self_bound(this);
        let o = self
            .arena
            .get_mut(this)
            .ok_or_else(|| TjsThrow::error("dangling object handle"))?;
        match &mut o.data {
            ObjectData::Native(store) => store
                .find_mut::<T>()
                .ok_or_else(|| TjsThrow::error("native instance type mismatch")),
            _ => Err(TjsThrow::error("object has no native state")),
        }
    }

    // ---- member resolution ------------------------------------------------

    fn is_legacy_class_ctx_data(&self, data: &ObjectData) -> bool {
        matches!(
            data,
            ObjectData::Closure(fo)
                if matches!(&fo.code, FunctionCode::Legacy(c) if c.context_type == LegacyContextType::Class)
        )
    }

}

fn char_byte_index(s: &str, n: usize) -> Option<usize> {
    if n == 0 {
        return Some(0);
    }
    s.char_indices().nth(n).map(|(i, _)| i)
}

fn collect_closure_children(props: &PropMap, out: &mut Vec<ObjId>) {
    for slot in props.values() {
        match slot {
            PropSlot::Data(Value::Object(id)) => out.push(*id),
            PropSlot::Accessor { get, set, .. } => {
                if let Some(AccessorGetter::Script(id)) = get {
                    out.push(*id);
                }
                if let Some(AccessorSetter::Script(id)) = set {
                    out.push(*id);
                }
            }
            PropSlot::Data(_) | PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {}
        }
    }
}
