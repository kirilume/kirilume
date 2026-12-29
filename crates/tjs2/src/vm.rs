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
    Argc, BinOp, CallArgKind, ClassTemplate, FunctionProto, Op, Program, PropertyTemplate, UnOp,
};
use crate::error::TjsThrow;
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
    pub call_missing: HashSet<ObjId>,
    /// Re-entrancy guard for missing member dispatch.
    pub missing_busy: HashSet<ObjId>,
    /// Most recent RegExp object that ran `test`/`exec` (original LastRegExp).
    pub last_regexp: Option<ObjId>,
    /// Out-argument writes requested by the native call currently executing
    /// (`*param[i] = ...` in the reference engine).
    native_out_writes: Vec<(usize, Value)>,
    /// Shared this-proxy object used by legacy register-machine frames (ra[-2]).
    pub(crate) legacy_proxy: Option<ObjId>,
    /// Instances currently running legacy class-context prologue code
    /// (`ctClass` contexts). Reference TJS2 has copied no class members onto
    /// `objthis` yet at this stage, so this-proxy lookups only see own props.
    pub(crate) legacy_class_init_insts: Vec<ObjId>,
    /// Names marked with TJS_HIDDENMEMBER (skipped by Scripts.getObjectKeys /
    /// foreach / struct comparison, still counted by getObjectCount).
    hidden_props: HashSet<(ObjId, String)>,
    /// Members whose script-side assignment is ignored (custom dispatch
    /// PropSet-swallow semantics, e.g. PackinOne's Scripts.loadDataPack).
    sticky_props: HashSet<(ObjId, String)>,
    /// Recycled stack-machine frames (locals/stack buffers) to avoid heap
    /// allocation on every call.
    frame_pool: Vec<Frame>,
    /// Recycled argument vectors for calls.
    pub(crate) arg_pool: Vec<Vec<Value>>,
    /// Recycled legacy out-argument slot lists.
    pub(crate) legacy_slot_pool: Vec<Vec<Option<i32>>>,
    /// Recycled register buffers for legacy bytecode frames.
    pub(crate) legacy_reg_pool: Vec<Vec<Value>>,
    /// When > 0, dictionary `this` lookups fall back to the global object.
    /// Used while running `finalize` callbacks (engine-internal invalidation).
    pub(crate) dict_global_fallback: u32,
    /// Preprocessor variables (`tTJS::PPValues`) of this script engine.
    pp_vars: crate::preprocess::PpVars,
}

struct Frame {
    pc: usize,
    stack: Vec<Value>,
    locals: Vec<Value>,
    this_obj: Option<ObjId>,
    /// `super` target for code running in this frame (primary base of the
    /// enclosing class); inherited by nested closures.
    super_class: Option<ObjId>,
    try_stack: Vec<usize>,
    /// Complete argument list this frame was invoked with (including extras
    /// beyond declared parameters); `...` forwards it unchanged.
    call_args: Vec<Value>,
    /// Base index for unnamed `*` rest arguments of the invoking function.
    unnamed_rest_base: u32,
    /// Closure object currently executing (for shared nested function
    /// declaration objects).
    closure_self: Option<ObjId>,
    /// Pending return value for Flow::Return.
    ret: Option<Value>,
}

impl Frame {
    fn this_id(&self, globals: ObjId) -> ObjId {
        self.this_obj.unwrap_or(globals)
    }
}

enum Flow {
    Next,
    Jump(u32),
    Return,
}

fn pop(stack: &mut Vec<Value>) -> Result<Value, TjsThrow> {
    stack
        .pop()
        .ok_or_else(|| TjsThrow::error("internal error: operand stack underflow"))
}

/// Copy native out-argument writes back to caller local slots recorded by the
/// compiler for this call instruction.
fn apply_out_writes(
    proto: &FunctionProto,
    pc: u32,
    frame: &mut Frame,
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
            if let Some(local) = frame.locals.get_mut(slot as usize) {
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
            call_missing: HashSet::new(),
            missing_busy: HashSet::new(),
            last_regexp: None,
            native_out_writes: Vec::new(),
            legacy_proxy: None,
            legacy_class_init_insts: Vec::new(),
            hidden_props: HashSet::new(),
            sticky_props: HashSet::new(),
            frame_pool: Vec::new(),
            arg_pool: Vec::new(),
            legacy_slot_pool: Vec::new(),
            legacy_reg_pool: Vec::new(),
            dict_global_fallback: 0,
            pp_vars: crate::preprocess::PpVars::default(),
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
    ///
    /// `extra_roots` must contain every object referenced from engine state
    /// outside the VM (host lists, pending events, native state tracers).
    /// Returns the number of collected objects.
    pub fn collect_garbage(&mut self, extra_roots: &[ObjId]) -> usize {
        if !self.can_collect_gc() {
            return 0;
        }
        let mut marked: HashSet<ObjId> = HashSet::new();
        let mut work: Vec<ObjId> = Vec::new();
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
            if !marked.insert(id) {
                continue;
            }
            let Some(o) = self.arena.get(id) else {
                continue;
            };
            if let Some(meta) = o.meta {
                work.push(meta);
            }
            for slot in o.props.values() {
                match slot {
                    PropSlot::Data(v) => {
                        if let Value::Object(id) = v {
                            work.push(*id);
                        }
                    }
                    PropSlot::Accessor { get, set, .. } => {
                        if let Some(AccessorGetter::Script(g)) = get {
                            work.push(*g);
                        }
                        if let Some(AccessorSetter::Script(s)) = set {
                            work.push(*s);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(cache) = &o.bound {
                for (_, v) in cache.iter() {
                    if let Value::Object(id) = v {
                        work.push(*id);
                    }
                }
            }
            match &o.data {
                ObjectData::Closure(fo) => {
                    if let Some(t) = fo.this_obj {
                        work.push(t);
                    }
                    if let Some(s) = fo.super_class {
                        work.push(s);
                    }
                    if let Some(c) = fo.canonical {
                        work.push(c);
                    }
                    if let FunctionCode::Legacy(ctx) = &fo.code {
                        ctx.gc_children(&mut work);
                    }
                }
                ObjectData::Class(cd) => {
                    if let Some(t) = cd.this_obj {
                        work.push(t);
                    }
                    if let Some(c) = cd.canonical {
                        work.push(c);
                    }
                    work.extend(cd.bases.iter().copied());
                    if let Some(b) = cd.base_init {
                        work.push(b);
                    }
                    if let Some(init) = cd.init {
                        work.push(init);
                    }
                    if let Some(ctor) = &cd.ctor {
                        if let Some(t) = ctor.this_obj {
                            work.push(t);
                        }
                        if let Some(s) = ctor.super_class {
                            work.push(s);
                        }
                        if let Some(c) = ctor.canonical {
                            work.push(c);
                        }
                        if let FunctionCode::Legacy(ctx) = &ctor.code {
                            ctx.gc_children(&mut work);
                        }
                    }
                }
                ObjectData::NativeFunction { this_obj, .. } => {
                    if let Some(t) = this_obj {
                        work.push(*t);
                    }
                }
                ObjectData::Native(store) => {
                    store.gc_children(&mut work);
                }
                ObjectData::None => {}
            }
        }

        let dead: Vec<ObjId> = self
            .arena
            .iter()
            .filter(|(id, _)| !marked.contains(id))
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
        if let Some(id) = self.last_regexp {
            if !marked.contains(&id) {
                self.last_regexp = None;
            }
        }
        self.call_missing.retain(|id| marked.contains(id));
        self.missing_busy.retain(|id| marked.contains(id));
        self.hidden_props.retain(|(id, _)| marked.contains(id));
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
        let program = self
            .compile_source(src)
            .map_err(|e| TjsThrow::error(e.to_string()))?;
        self.execute_program_with_this(program, this_obj)
    }

    /// Evaluate `src` as a TJS2 expression in `this_obj`'s context, returning
    /// the expression's value (original `TVPExecuteExpression`).
    pub fn eval_expression_with_this(
        &mut self,
        src: &str,
        this_obj: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let program = match self.compile_expression_source(src, true) {
            Ok(p) => p,
            Err(e) => return Err(TjsThrow::error(e.to_string())),
        };
        self.execute_program_with_this(program, this_obj)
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
        let fn_base = self.program.functions.len() as u32;
        let cls_base = self.program.classes.len() as u32;
        for f in &program.functions {
            let mut code = f.code.clone();
            for op in &mut code {
                match op {
                    Op::MakeClosure(i) => *i += fn_base,
                    Op::MakeClass(i) | Op::MakeClassDeferred(i) => *i += cls_base,
                    Op::DefineProperty(_, get, set) => {
                        if let Some(i) = get {
                            *i += fn_base;
                        }
                        if let Some(i) = set {
                            *i += fn_base;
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
                code,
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
        let entry_idx = fn_base + program.entry;
        let entry = self
            .program
            .function(entry_idx)
            .ok_or_else(|| TjsThrow::error("internal error: missing entry function"))?;
        let globals = self.globals;
        self.invoke(&entry, Some(this_obj.unwrap_or(globals)), None, Vec::new(), None)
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
            data: ObjectData::Class(cd),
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

    #[inline]
    fn array_set_exact(&mut self, id: ObjId, i: usize, val: Value) -> bool {
        match self.arena.get_mut(id).map(|o| &mut o.data) {
            Some(ObjectData::Native(store)) => {
                if let Some(s) = store.find_mut::<crate::array::ArrayState>() {
                    if i >= s.items.len() {
                        s.items.resize(i + 1, Value::Void);
                    }
                    s.items[i] = val;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Access the native state of type `T` attached to `this`.
    pub fn native_state<T: NativeState>(&self, this: ObjId) -> Result<&T, TjsThrow> {
        let o = self
            .arena
            .get(this)
            .ok_or_else(|| TjsThrow::error("dangling object handle"))?;
        match &o.data {
            ObjectData::Native(store) => store
                .find::<T>()
                .ok_or_else(|| TjsThrow::error("native instance type mismatch")),
            _ => Err(TjsThrow::error("object has no native state")),
        }
    }

    pub fn native_state_mut<T: NativeState>(&mut self, this: ObjId) -> Result<&mut T, TjsThrow> {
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

    pub(crate) fn resolve_member(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        self.ensure_class_bases_for_lookup(start)?;
        self.resolve_member_inner(start, name)
    }

    fn resolve_member_inner(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        let start_is_class = self.is_class_object(start);
        // Fast path: own property on the starting object (the common case for
        // globals, instances and dictionaries). Avoids every heap allocation.
        if let Some(o) = self.arena.get(start) {
            if let Some(slot) = o.props.get(name) {
                let skip_static = !start_is_class
                    && match slot {
                        PropSlot::NativeMethod(def) => def.flags.is_static,
                        PropSlot::Accessor { is_static, .. } => *is_static,
                        _ => false,
                    };
                if !skip_static {
                    let from_class = matches!(o.data, ObjectData::Class(_))
                        || self.is_legacy_class_ctx_data(&o.data);
                    return Ok(Some(MemberHit {
                        slot: slot.clone(),
                        from_class,
                    }));
                }
            }
        }
        // General search with inline stacks: inheritance chains are short and
        // two heap allocations per lookup otherwise dominate script loops.
        const CAP: usize = 48;
        let mut stack = [start; CAP];
        let mut sp = 1usize;
        let mut visited = [start; CAP];
        let mut vlen = 0usize;
        loop {
            if sp == 0 {
                return Ok(None);
            }
            sp -= 1;
            let cur = stack[sp];
            let mut seen = false;
            for i in 0..vlen {
                if visited[i] == cur {
                    seen = true;
                    break;
                }
            }
            if seen {
                continue;
            }
            if vlen >= 256 {
                return Err(TjsThrow::error(
                    "member lookup chain too deep (cyclic class?)",
                ));
            }
            if vlen >= CAP {
                return self.resolve_member_slow(start, name);
            }
            visited[vlen] = cur;
            vlen += 1;

            let mut need_slow = false;
            let mut legacy_pending: Option<(Rc<LegacyContext>, Option<ObjId>, Option<ObjId>)> =
                None;
            {
                let Some(o) = self.arena.get(cur) else {
                    continue;
                };
                if let Some(slot) = o.props.get(name) {
                    let skip_static = !start_is_class
                        && match slot {
                            PropSlot::NativeMethod(def) => def.flags.is_static,
                            PropSlot::Accessor { is_static, .. } => *is_static,
                            _ => false,
                        };
                    if !skip_static {
                        let from_class = matches!(o.data, ObjectData::Class(_))
                            || self.is_legacy_class_ctx_data(&o.data);
                        return Ok(Some(MemberHit {
                            slot: slot.clone(),
                            from_class,
                        }));
                    }
                }
                let meta = o.meta;
                match &o.data {
                    ObjectData::Class(cd) => {
                        // Push order (LIFO): meta, bases in source order,
                        // canonical -> pops canonical, last base..first, meta.
                        if let Some(m) = meta {
                            if sp >= CAP {
                                need_slow = true;
                            } else {
                                stack[sp] = m;
                                sp += 1;
                            }
                        }
                        if !need_slow {
                            for b in &cd.bases {
                                if sp >= CAP {
                                    need_slow = true;
                                    break;
                                }
                                stack[sp] = *b;
                                sp += 1;
                            }
                        }
                        if !need_slow {
                            if let Some(cid) = cd.canonical {
                                if cid != cur {
                                    if sp >= CAP {
                                        need_slow = true;
                                    } else {
                                        stack[sp] = cid;
                                        sp += 1;
                                    }
                                }
                            }
                        }
                    }
                    ObjectData::Closure(fo) => match &fo.code {
                        FunctionCode::Legacy(ctx) => {
                            legacy_pending = Some((ctx.clone(), fo.canonical, meta));
                        }
                        FunctionCode::Stack(_) => {
                            if let Some(m) = meta {
                                if sp >= CAP {
                                    need_slow = true;
                                } else {
                                    stack[sp] = m;
                                    sp += 1;
                                }
                            }
                            if !need_slow {
                                if let Some(cid) = fo.canonical {
                                    if cid != cur {
                                        if sp >= CAP {
                                            need_slow = true;
                                        } else {
                                            stack[sp] = cid;
                                            sp += 1;
                                        }
                                    }
                                }
                            }
                        }
                    },
                    _ => {
                        if let Some(m) = meta {
                            if sp >= CAP {
                                need_slow = true;
                            } else {
                                stack[sp] = m;
                                sp += 1;
                            }
                        }
                    }
                }
            }
            if need_slow {
                return self.resolve_member_slow(start, name);
            }
            if let Some((ctx, canonical, meta)) = legacy_pending {
                if let Some(cid) = canonical {
                    if cid != cur {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = cid;
                        sp += 1;
                    }
                    if let Some(m) = meta {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = m;
                        sp += 1;
                    }
                } else {
                    if let Some(m) = meta {
                        if sp >= CAP {
                            return self.resolve_member_slow(start, name);
                        }
                        stack[sp] = m;
                        sp += 1;
                    }
                    // Reference instance member lookup never walks a legacy
                    // class context's SuperClassGetter: inheritance becomes
                    // visible on the instance only after each base context's
                    // REGMEMBER copies its members onto `objthis`.
                    if ctx.context_type == LegacyContextType::Class
                        && ctx.super_getter.is_some()
                    {
                        let supers = legacy::legacy_super_classes(self, &ctx)?;
                        for sid in supers.into_iter().rev() {
                            if sp >= CAP {
                                return self.resolve_member_slow(start, name);
                            }
                            stack[sp] = sid;
                            sp += 1;
                        }
                    }
                }
            }
        }
    }

    fn resolve_member_slow(&mut self, start: ObjId, name: &str) -> Result<Option<MemberHit>, TjsThrow> {
        let start_is_class = self.is_class_object(start);
        let mut stack: Vec<ObjId> = vec![start];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cur) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            if visited.len() >= 256 {
                return Err(TjsThrow::error(
                    "member lookup chain too deep (cyclic class?)",
                ));
            }
            visited.push(cur);
            enum Step {
                Found(PropSlot, bool),
                Push(Vec<ObjId>),
                Legacy {
                    ctx: Rc<LegacyContext>,
                    canonical: Option<ObjId>,
                    meta: Option<ObjId>,
                },
                None,
            }
            let step = {
                let Some(o) = self.arena.get(cur) else {
                    continue;
                };
                let mut found: Option<(PropSlot, bool)> = None;
                if let Some(slot) = o.props.get(name) {
                    let skip_static = !start_is_class
                        && match slot {
                            PropSlot::NativeMethod(def) => def.flags.is_static,
                            PropSlot::Accessor { is_static, .. } => *is_static,
                            _ => false,
                        };
                    if !skip_static {
                        let from_class = matches!(o.data, ObjectData::Class(_))
                            || self.is_legacy_class_ctx_data(&o.data);
                        found = Some((slot.clone(), from_class));
                    }
                }
                if let Some((slot, from_class)) = found {
                    Step::Found(slot, from_class)
                } else {
                    let meta = o.meta;
                    let mut next: Vec<ObjId> = Vec::new();
                    match &o.data {
                        ObjectData::Class(cd) => {
                            // LIFO: push bases in source order so the last base
                            // is searched first (TJS2 superclass proxy order);
                            // meta (if any) has the lowest priority. A CHGTHIS
                            // wrapper forwards to its canonical class object.
                            if let Some(meta) = meta {
                                next.push(meta);
                            }
                            for b in &cd.bases {
                                next.push(*b);
                            }
                            if let Some(cid) = cd.canonical {
                                if cid != cur {
                                    next.push(cid);
                                }
                            }
                            Step::Push(next)
                        }
                        ObjectData::Closure(fo) => match &fo.code {
                            FunctionCode::Legacy(ctx) => Step::Legacy {
                                ctx: ctx.clone(),
                                canonical: fo.canonical,
                                meta,
                            },
                            FunctionCode::Stack(_) => {
                                if let Some(meta) = meta {
                                    next.push(meta);
                                }
                                if let Some(cid) = fo.canonical {
                                    if cid != cur {
                                        next.push(cid);
                                    }
                                }
                                if next.is_empty() {
                                    Step::None
                                } else {
                                    Step::Push(next)
                                }
                            }
                        },
                        _ => {
                            if let Some(meta) = meta {
                                next.push(meta);
                            }
                            if next.is_empty() {
                                Step::None
                            } else {
                                Step::Push(next)
                            }
                        }
                    }
                }
            };
            match step {
                Step::Found(slot, from_class) => {
                    return Ok(Some(MemberHit { slot, from_class }))
                }
                Step::Push(next) => {
                    // First pushed is popped last; bases[last] is pushed last
                    // and therefore searched first.
                    for id in next {
                        stack.push(id);
                    }
                }
                Step::Legacy {
                    ctx,
                    canonical,
                    meta,
                } => {
                    if let Some(cid) = canonical {
                        if cid != cur {
                            stack.push(cid);
                        }
                        // The canonical context object handles its own super
                        // class proxy lookup when it is visited.
                        if let Some(meta) = meta {
                            stack.push(meta);
                        }
                        continue;
                    }
                    // Push order is reverse of the desired search order:
                    // meta has lowest priority, then super classes (last
                    // declared base first), and there is no canonical here.
                    if let Some(meta) = meta {
                        stack.push(meta);
                    }
                    // Reference instance member lookup never walks a legacy
                    // class context's SuperClassGetter: inheritance becomes
                    // visible on the instance only after each base context's
                    // REGMEMBER copies its members onto `objthis`.
                    if ctx.context_type == LegacyContextType::Class
                        && ctx.super_getter.is_some()
                    {
                        let supers = legacy::legacy_super_classes(self, &ctx)?;
                        for sid in supers.into_iter().rev() {
                            stack.push(sid);
                        }
                    }
                }
                Step::None => {}
            }
        }
        Ok(None)
    }

    fn bound_get(&self, receiver: ObjId, key: BoundKey) -> Option<Value> {
        let o = self.arena.get(receiver)?;
        o.bound
            .as_ref()?
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    }

    fn bound_put(&mut self, receiver: ObjId, key: BoundKey, val: Value) {
        if let Some(o) = self.arena.get_mut(receiver) {
            let list = o.bound.get_or_insert_with(|| Box::new(Vec::new()));
            if !list.iter().any(|(k, _)| *k == key) {
                list.push((key, val));
            }
        }
    }

    /// Reading a class-defined method through an instance binds `this` to that
    /// receiver (TJS2 copies class members into each instance with `ObjThis`
    /// set; we bind lazily on read instead). The bound wrapper is cached on
    /// the receiver to avoid allocating one per method lookup.
    fn bind_member_value(&mut self, receiver: ObjId, v: Value) -> Value {
        if let Value::Object(fid) = v {
            let unbound = self.arena.get(fid).and_then(|o| match &o.data {
                ObjectData::Closure(fo) if fo.this_obj.is_none() => Some(fo.clone()),
                _ => None,
            });
            if let Some(mut fo) = unbound {
                let key = BoundKey::Closure(fid);
                if let Some(cached) = self.bound_get(receiver, key) {
                    return cached;
                }
                fo.this_obj = Some(receiver);
                if fo.canonical.is_none() {
                    fo.canonical = Some(fid);
                }
                let nid = self.alloc_obj(ScriptObject::closure(fo));
                let bound = Value::Object(nid);
                self.bound_put(receiver, key, bound.clone());
                return bound;
            }
            return Value::Object(fid);
        }
        v
    }

    pub(crate) fn call_getter(&mut self, this: ObjId, get: Option<AccessorGetter>) -> Result<Value, TjsThrow> {
        match get {
            Some(AccessorGetter::Native(f)) => f(self, this),
            Some(AccessorGetter::Script(id)) => {
                self.call_value(Value::Object(id), Some(this), Vec::new())
            }
            None => Ok(Value::Void),
        }
    }

    pub(crate) fn call_setter(
        &mut self,
        this: ObjId,
        set: Option<AccessorSetter>,
        val: Value,
        name: &str,
    ) -> Result<(), TjsThrow> {
        match set {
            Some(AccessorSetter::Native(f)) => f(self, this, val),
            Some(AccessorSetter::Script(id)) => {
                self.call_value(Value::Object(id), Some(this), vec![val])?;
                Ok(())
            }
            None => Err(TjsThrow::error(format!("property '{}' is read-only", name))),
        }
    }

    pub(crate) fn member_get(&mut self, receiver: ObjId, hit: MemberHit) -> Result<Value, TjsThrow> {
        match hit.slot {
            PropSlot::Data(v) => {
                if !matches!(v, Value::Object(_)) {
                    // Scalar data values are never property objects and never
                    // need this-binding; skip receiver class inspection.
                    return Ok(v);
                }
                let receiver_is_class = self.is_class_object(receiver);
                let effective = if receiver_is_class {
                    self.effective_class_this(receiver)
                } else {
                    receiver
                };
                // A stored legacy property context acts like the reference
                // TJSDefaultPropGet: invoke its getter with the property
                // closure's bound ObjThis, or the receiver's selected objthis.
                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                    let default_this = if receiver_is_class {
                        effective
                    } else {
                        receiver
                    };
                    let sel = pthis.unwrap_or(default_this);
                    return legacy::call_legacy_property_get(self, &pctx, sel);
                }
                if let Value::Object(pid) = &v {
                    if self.is_property_object(*pid) {
                        let default_this = if receiver_is_class {
                            effective
                        } else {
                            receiver
                        };
                        let st_this = self.property_object_this(*pid);
                        let sel = st_this.unwrap_or(default_this);
                        return self.property_object_get(*pid, sel);
                    }
                }
                // TJS2 copies class members into each instance with ObjThis
                // set to the instance; class objects themselves keep their
                // member closures unbound (ObjThis == NULL). We bind lazily on
                // read instead of copying.
                if hit.from_class && !receiver_is_class {
                    Ok(self.bind_member_value(receiver, v))
                } else {
                    Ok(v)
                }
            }
            PropSlot::Accessor { get, .. } => {
                let this = if self.is_class_object(receiver) {
                    self.effective_class_this(receiver)
                } else {
                    receiver
                };
                self.call_getter(this, get)
            }
            PropSlot::NativeMethod(def) => match def.kind {
                NativeMemberKind::Method(f) => {
                    // Native class objects store unbound method closures
                    // (ObjThis == NULL); instances get a bound copy. Reading a
                    // method from the class object keeps it unbound so a later
                    // call inherits the caller's `this`.
                    let receiver_is_class = self.is_class_object(receiver);
                    let bound_this = if receiver_is_class { None } else { Some(receiver) };
                    let key = BoundKey::NativeMethod(def as *const NativeMemberDef as usize);
                    if let Some(cached) = self.bound_get(receiver, key) {
                        return Ok(cached);
                    }
                    let id = self.alloc_obj(ScriptObject::native_function(f, bound_this));
                    let bound = Value::Object(id);
                    self.bound_put(receiver, key, bound.clone());
                    Ok(bound)
                }
                NativeMemberKind::Property { .. } => Err(TjsThrow::error("invalid native member")),
            },
            PropSlot::NativeCtor(def) => {
                let f = def
                    .construct
                    .ok_or_else(|| TjsThrow::error("native class has no constructor"))?;
                let key = BoundKey::NativeCtor(def as *const NativeClassDef as usize);
                if let Some(cached) = self.bound_get(receiver, key) {
                    return Ok(cached);
                }
                let receiver_is_class = self.is_class_object(receiver);
                let bound_this = if receiver_is_class { None } else { Some(receiver) };
                let id = self.alloc_obj(ScriptObject::native_function(f, bound_this));
                let bound = Value::Object(id);
                self.bound_put(receiver, key, bound.clone());
                Ok(bound)
            }
        }
    }

    fn caller_this(&self) -> ObjId {
        self.current_this.last().copied().unwrap_or(self.globals)
    }

    pub(crate) fn is_class_object(&self, id: ObjId) -> bool {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Class(_)) => true,
            Some(ObjectData::Closure(fo)) => matches!(
                &fo.code,
                FunctionCode::Legacy(c) if c.context_type == LegacyContextType::Class
            ),
            _ => false,
        }
    }

    /// A class object value carries `ObjThis == NULL` in TJS2 (unlike normal
    /// object values), so accessing or invoking members through it forwards
    /// the caller's `this` (`ra[-1]` in the reference VM). This is what makes
    /// KAG's `global.Base.Base(env)` and `sbclass.method(...)` patterns work.
    pub(crate) fn effective_class_this(&self, receiver: ObjId) -> ObjId {
        if self.is_class_object(receiver) {
            if let Some(o) = self.arena.get(receiver) {
                match &o.data {
                    ObjectData::Closure(fo) if matches!(fo.code, FunctionCode::Legacy(_)) => {
                        if let Some(t) = fo.this_obj {
                            return t;
                        }
                    }
                    ObjectData::Class(cd) => {
                        if let Some(t) = cd.this_obj {
                            return t;
                        }
                    }
                    _ => {}
                }
            }
            self.caller_this()
        } else {
            receiver
        }
    }

    pub(crate) fn find_class_ops<T: Copy>(&self, start: ObjId, pick: fn(&ClassOps) -> Option<T>) -> Option<T> {
        const CAP: usize = 32;
        let mut stack = [start; CAP];
        let mut sp = 1usize;
        let mut visited = [start; CAP];
        let mut vlen = 0usize;
        while sp > 0 {
            sp -= 1;
            let cur = stack[sp];
            let mut seen = false;
            for i in 0..vlen {
                if visited[i] == cur {
                    seen = true;
                    break;
                }
            }
            if seen {
                continue;
            }
            if vlen >= 256 {
                break;
            }
            if vlen >= CAP {
                return self.find_class_ops_slow(start, pick);
            }
            visited[vlen] = cur;
            vlen += 1;
            let Some(o) = self.arena.get(cur) else {
                continue;
            };
            match &o.data {
                ObjectData::Class(cd) => {
                    if let Some(v) = pick(cd.ops) {
                        return Some(v);
                    }
                    for b in &cd.bases {
                        if sp >= CAP {
                            return self.find_class_ops_slow(start, pick);
                        }
                        stack[sp] = *b;
                        sp += 1;
                    }
                }
                _ => {
                    if let Some(meta) = o.meta {
                        if sp >= CAP {
                            return self.find_class_ops_slow(start, pick);
                        }
                        stack[sp] = meta;
                        sp += 1;
                    }
                }
            }
        }
        None
    }

    fn find_class_ops_slow<T: Copy>(&self, start: ObjId, pick: fn(&ClassOps) -> Option<T>) -> Option<T> {
        let mut stack = vec![start];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cur) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            if visited.len() >= 256 {
                break;
            }
            visited.push(cur);
            let Some(o) = self.arena.get(cur) else {
                continue;
            };
            match &o.data {
                ObjectData::Class(cd) => {
                    if let Some(v) = pick(cd.ops) {
                        return Some(v);
                    }
                    for b in &cd.bases {
                        stack.push(*b);
                    }
                }
                _ => {
                    if let Some(meta) = o.meta {
                        stack.push(meta);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn ensure_valid(&self, id: ObjId) -> Result<(), TjsThrow> {
        match self.arena.get(id) {
            None => Err(TjsThrow::error("dangling object handle")),
            Some(o) if o.invalidated => Err(TjsThrow::error("invalid object")),
            Some(_) => Ok(()),
        }
    }

    pub fn is_instance_of_named(&self, value: &Value, name: &str) -> bool {
        self.is_instance_named(value, name)
    }

    pub fn own_host_id(&self, id: ObjId) -> ObjId {
        self.raw_host(id)
    }

    fn raw_host(&self, id: ObjId) -> ObjId {
        if let Some(o) = self.arena.get(id) {
            match &o.data {
                ObjectData::Closure(fo) => {
                    if let Some(c) = fo.canonical {
                        return c;
                    }
                }
                ObjectData::Class(cd) => {
                    if let Some(c) = cd.canonical {
                        return c;
                    }
                }
                _ => {}
            }
        }
        id
    }

    pub fn mark_prop_sticky(&mut self, id: ObjId, name: &str) {
        self.sticky_props.insert((id, name.to_string()));
    }

    pub fn is_prop_sticky(&self, id: ObjId, name: &str) -> bool {
        !self.sticky_props.is_empty() && self.sticky_props.contains(&(id, name.to_string()))
    }

    pub fn set_member_hidden(&mut self, id: ObjId, name: &str, hidden: bool) {
        let key = (self.raw_host(id), name.to_string());
        if hidden {
            self.hidden_props.insert(key);
        } else {
            self.hidden_props.remove(&key);
        }
    }

    pub fn is_member_hidden(&self, id: ObjId, name: &str) -> bool {
        self.hidden_props
            .contains(&(self.raw_host(id), name.to_string()))
    }

    pub fn function_bound_this(&self, v: &Value) -> Option<ObjId> {
        let Value::Object(id) = v else { return None };
        match self.arena.get(*id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => fo.this_obj,
            Some(ObjectData::NativeFunction { this_obj, .. }) => *this_obj,
            _ => None,
        }
    }

    /// Member read used by scriptsEx.propGet: distinguishes an existing void
    /// member/dictionary fallback from a missing member, and honours ignoreprop.
    pub fn get_prop_checked(
        &mut self,
        receiver: &Value,
        name: &str,
        ignoreprop: bool,
        must_exist: bool,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                if self.is_legacy_proxy(id) {
                    let g = self.globals;
                    let caller = self.current_this.last().copied().unwrap_or(g);
                    if let Some(v) = self.get_prop_checked(
                        &Value::Object(caller),
                        name,
                        ignoreprop,
                        must_exist,
                    )? {
                        return Ok(Some(v));
                    }
                    if caller != g {
                        return self.get_prop_checked(
                            &Value::Object(g),
                            name,
                            ignoreprop,
                            must_exist,
                        );
                    }
                    return Ok(None);
                }
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    if ignoreprop {
                        match &hit.slot {
                            PropSlot::Data(v) => return Ok(Some(v.clone())),
                            PropSlot::Accessor { get, set, .. } => {
                                let v = self.accessor_raw_value(id, *get, *set);
                                return Ok(Some(v));
                            }
                            _ => {}
                        }
                    }
                    return Ok(Some(self.member_get(id, hit)?));
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(Some(v));
                    }
                }
                if !ignoreprop {
                    if let Some(v) = self.missing_get(id, name)? {
                        return Ok(Some(v));
                    }
                }
                if !must_exist && self.is_dictionary_object(id) {
                    return Ok(Some(Value::Void));
                }
                Ok(None)
            }
            Value::String(_) | Value::Octet(_) => {
                Ok(Some(self.get_prop_value(receiver, name)?))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            _ => Err(TjsThrow::error("cannot convert to Object")),
        }
    }

    /// Member write used by scriptsEx.propSet (flags encoded in booleans).
    pub fn set_prop_checked(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
        ensure: bool,
        ignoreprop: bool,
        hidden: bool,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if ignoreprop {
            let host = self.raw_host(id);
            let exists = self
                .arena
                .get(host)
                .map(|o| o.props.contains_key(name))
                .unwrap_or(false);
            if !ensure && !exists {
                return Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)));
            }
            if let Some(o) = self.arena.get_mut(host) {
                o.props.insert(name.to_string(), PropSlot::Data(val));
            }
            self.set_member_hidden(host, name, hidden);
            return Ok(());
        }
        if !ensure {
            let exists = self
                .arena
                .get(id)
                .map(|o| o.props.contains_key(name))
                .unwrap_or(false)
                || self.resolve_member(id, name)?.is_some();
            if !exists && !self.call_missing.contains(&id) {
                return Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)));
            }
        }
        self.set_prop_value(target, name, val)?;
        self.set_member_hidden(id, name, hidden);
        Ok(())
    }

    /// PropGetByNum-style read used by scriptsEx.propGet.
    pub fn get_index_checked(
        &mut self,
        target: &Value,
        idx: &Value,
        ignoreprop: bool,
        must_exist: bool,
    ) -> Result<Option<Value>, TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if let Some(len) = self.array_len_of(id) {
            match idx {
                Value::Integer(n) => {
                    if *n >= 0 && (*n as usize) < len {
                        if let Some(v) = self.array_get_exact(id, *n as usize) {
                            return Ok(Some(v));
                        }
                    }
                    return Ok(Some(Value::Void));
                }
                _ => {
                    let key = ops::to_string(idx);
                    return self.get_prop_checked(target, &key, ignoreprop, must_exist);
                }
            }
        }
        let key = ops::to_string(idx);
        self.get_prop_checked(target, &key, ignoreprop, must_exist)
    }

    /// PropSetByNum-style write used by scriptsEx.propSet.
    pub fn set_index_checked(
        &mut self,
        target: &Value,
        idx: &Value,
        val: Value,
        ensure: bool,
        ignoreprop: bool,
        hidden: bool,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(match target {
                Value::Null => TjsThrow::error("null access"),
                _ => TjsThrow::error("cannot convert to Object"),
            });
        };
        let id = *id;
        self.ensure_valid(id)?;
        if self.array_len_of(id).is_some() {
            self.set_index(target, idx, val)?;
            return Ok(());
        }
        let key = ops::to_string(idx);
        self.set_prop_checked(target, &key, val, ensure, ignoreprop, hidden)
    }

    /// Whether an own data slot can be returned directly by the
    /// LoadThisMember fast path without property-object/getter binding.
    fn fast_member_readable(&self, v: &Value) -> bool {
        match v {
            Value::Object(id) => match self.arena.get(*id).map(|o| &o.data) {
                Some(ObjectData::Native(store)) => !store
                    .components
                    .iter()
                    .any(|c| std::ptr::eq(c.class, &PROPERTY_OBJ_CLASS)),
                Some(ObjectData::Closure(fo)) => match &fo.code {
                    FunctionCode::Legacy(ctx) => ctx.context_type != LegacyContextType::Property,
                    _ => true,
                },
                _ => true,
            },
            _ => true,
        }
    }

    pub fn get_prop_value(&mut self, receiver: &Value, name: &str) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Some(o) = self.arena.get(id) {
                    if let Some(PropSlot::Data(v)) = o.props.get(name) {
                        if !matches!(v, Value::Object(_)) {
                            return Ok(v.clone());
                        }
                    }
                }
                if let Some(hit) = self.resolve_member(id, name)? {
                    return self.member_get(id, hit);
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(v);
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(v);
                }
                Ok(Value::Void)
            }
            Value::String(s) => {
                if name == "length" {
                    Ok(Value::Integer(s.chars().count() as i64))
                } else {
                    Ok(Value::Void)
                }
            }
            Value::Octet(b) => {
                if name == "length" {
                    Ok(Value::Integer(b.len() as i64))
                } else if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    let n = octet_atoi(name);
                    if n < 0 || n as usize >= b.len() {
                        Err(TjsThrow::error("range error"))
                    } else {
                        Ok(Value::Integer(b[n as usize] as i64))
                    }
                } else {
                    Err(TjsThrow::error(format!("member '{}' not found", name)))
                }
            }
            _ => Ok(Value::Void),
        }
    }

    /// `this.<name>` with TJS2 `this-proxy` semantics: when `this` does not
    /// have the member, fall back to the global object (unless `this` IS the
    /// global object).
    fn get_this_member(&mut self, this: ObjId, name: &str) -> Result<Value, TjsThrow> {
        self.ensure_valid(this)?;
        if let Some(o) = self.arena.get(this) {
            if let Some(PropSlot::Data(v)) = o.props.get(name) {
                if !matches!(v, Value::Object(_)) {
                    return Ok(v.clone());
                }
            }
        }
        if let Some(hit) = self.resolve_member(this, name)? {
            return self.member_get(this, hit);
        }
        if self.dict_global_fallback == 0 && crate::dictionary::is_dictionary_object(self, this) {
            // tTJSDictionary Object's PropGet succeeds with void for missing
            // members, so a context object used by Scripts.eval resolves
            // unknown identifiers to void without falling back to global.
            return Ok(Value::Void);
        }
        if this != self.globals {
            if let Some(hit) = self.resolve_member(self.globals, name)? {
                let g = self.globals;
                return self.member_get(g, hit);
            }
        }
        if let Some(h) = self.find_class_ops(this, |o| o.get_member) {
            if let Some(v) = h(self, this, name)? {
                return Ok(v);
            }
        }
        if let Some(v) = self.missing_get(this, name)? {
            return Ok(v);
        }
        Err(TjsThrow::error(format!("Member \"{}\" does not exist", name)))
    }

    /// Raw member read (`GPDS` / `GPIS` / `&`): returns the stored member value
    /// without invoking property objects; accessor slots yield a `Property`
    /// value that keeps the getter/setter pair.
    fn raw_get_member(
        &mut self,
        receiver: &Value,
        name: &str,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if self.is_legacy_proxy(id) {
                    return self.raw_get_member(&Value::Object(caller_this), name, caller_this);
                }
                if let Some(hit) = self.resolve_member(id, name)? {
                    match &hit.slot {
                        PropSlot::Data(v) => return Ok(v.clone()),
                        PropSlot::Accessor { get, set, .. } => {
                            return Ok(self.accessor_raw_value(id, *get, *set));
                        }
                        _ => return self.member_get(id, hit),
                    }
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(v);
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(v);
                }
                if self.is_dictionary_object(id) {
                    return Ok(Value::Void);
                }
                Err(TjsThrow::error(format!(
                    "Member \"{}\" does not exist",
                    name
                )))
            }
            Value::String(_) | Value::Octet(_) => self.get_prop_value(receiver, name),
            Value::Null => Err(TjsThrow::error("null access")),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    fn raw_get_index(
        &mut self,
        receiver: &Value,
        idx: &Value,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Value::Integer(n) = idx {
                    if let Some(len) = self.array_len_of(id) {
                        if *n >= 0 && (*n as usize) < len {
                            if let Some(v) = self.array_get_exact(id, *n as usize) {
                                return Ok(v);
                            }
                        }
                        return Ok(Value::Void);
                    }
                }
                let key = ops::to_string(idx);
                self.raw_get_member(receiver, &key, caller_this)
            }
            _ => self.raw_get_member(receiver, &ops::to_string(idx), caller_this),
        }
    }

    /// Existence-aware member lookup for `typeof`: `None` means the member
    /// was not found (`"undefined"`), `Some(Void)` is an existing void member
    /// (`"void"`), matching `TypeOfMemberDirect`'s `TJS_E_MEMBERNOTFOUND`
    /// handling in the reference VM.
    fn lookup_member_exist(
        &mut self,
        receiver: &Value,
        name: &str,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    return Ok(Some(self.member_get(id, hit)?));
                }
                if let Some(h) = self.find_class_ops(id, |o| o.get_member) {
                    if let Some(v) = h(self, id, name)? {
                        return Ok(Some(v));
                    }
                }
                if let Some(v) = self.missing_get(id, name)? {
                    return Ok(Some(v));
                }
                Ok(None)
            }
            Value::String(s) => {
                if name == "length" {
                    Ok(Some(Value::Integer(s.chars().count() as i64)))
                } else {
                    Ok(None)
                }
            }
            Value::Octet(b) => {
                if name == "length" {
                    Ok(Some(Value::Integer(b.len() as i64)))
                } else if name.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    let n = octet_atoi(name);
                    if n >= 0 && (n as usize) < b.len() {
                        Ok(Some(Value::Integer(b[n as usize] as i64)))
                    } else {
                        Ok(None)
                    }
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    fn lookup_this_member_exist(
        &mut self,
        this: ObjId,
        name: &str,
    ) -> Result<Option<Value>, TjsThrow> {
        self.ensure_valid(this)?;
        if let Some(hit) = self.resolve_member(this, name)? {
            return Ok(Some(self.member_get(this, hit)?));
        }
        if this != self.globals {
            if let Some(hit) = self.resolve_member(self.globals, name)? {
                let g = self.globals;
                return Ok(Some(self.member_get(g, hit)?));
            }
        }
        if let Some(h) = self.find_class_ops(this, |o| o.get_member) {
            if let Some(v) = h(self, this, name)? {
                return Ok(Some(v));
            }
        }
        if let Some(v) = self.missing_get(this, name)? {
            return Ok(Some(v));
        }
        Ok(None)
    }

    /// Raw member write bypassing property accessors (`TJS_IGNOREPROP`).
    fn set_prop_ignore(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let Value::Object(id) = target else {
            return Err(TjsThrow::error("cannot set property on a non-object"));
        };
        self.ensure_valid(*id)?;
        if let Some(o) = self.arena.get_mut(*id) {
            match o.props.get_mut(name) {
                Some(slot) => *slot = PropSlot::Data(val),
                None => {
                    o.props.insert(name.to_string(), PropSlot::Data(val));
                }
            }
        }
        Ok(())
    }

    fn lookup_index_exist(
        &mut self,
        receiver: &Value,
        idx: &Value,
    ) -> Result<Option<Value>, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                // Array items are stored in ArrayState; check bounds so an
                // existing void element stays distinct from a missing index.
                if let Ok(st) = self.native_state::<crate::array::ArrayState>(id) {
                    if let Value::Integer(i) = idx {
                        if *i >= 0 && (*i as usize) < st.items.len() {
                            return Ok(Some(st.items[*i as usize].clone()));
                        }
                        return Ok(None);
                    }
                }
                if let Some(f) = self.find_class_ops(id, |o| o.get_index) {
                    let v = f(self, id, idx)?;
                    return Ok(if v.is_void() { None } else { Some(v) });
                }
                let key = ops::to_string(idx);
                self.lookup_member_exist(receiver, &key)
            }
            Value::String(s) => {
                if let Some(i) = index_to_usize(idx) {
                    Ok(s.chars().nth(i).map(|c| Value::string(c.to_string())))
                } else {
                    Ok(None)
                }
            }
            Value::Octet(b) => {
                let n = match idx {
                    Value::Integer(i) => Some(*i),
                    Value::Real(r) => Some(*r as i64),
                    Value::String(s) => {
                        let t: &str = s;
                        if t == "length" {
                            return Ok(Some(Value::Integer(b.len() as i64)));
                        }
                        if t.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            Some(octet_atoi(t))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match n {
                    Some(n) if n >= 0 && (n as usize) < b.len() => {
                        Ok(Some(Value::Integer(b[n as usize] as i64)))
                    }
                    Some(_) => Ok(None),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    fn set_on_object(&mut self, id: ObjId, name: &str, val: Value) -> Result<(), TjsThrow> {
        self.ensure_valid(id)?;
        if !self.sticky_props.is_empty() && self.sticky_props.contains(&(id, name.to_string())) {
            return Ok(());
        }
        enum OwnSet {
            None,
            Hook(Value),
            Accessor(Option<AccessorSetter>),
        }
        // Fast path: update an existing own slot in place (no key alloc).
        let mut own = OwnSet::None;
        if let Some(o) = self.arena.get_mut(id) {
            if let Some(slot) = o.props.get_mut(name) {
                match slot {
                    PropSlot::Data(v) => match v {
                        Value::Object(_) => {
                            own = OwnSet::Hook(v.clone());
                        }
                        _ => {
                            *v = val;
                            return Ok(());
                        }
                    },
                    PropSlot::Accessor { set, .. } => {
                        own = OwnSet::Accessor(*set);
                    }
                    PropSlot::NativeMethod(_) | PropSlot::NativeCtor(_) => {
                        *slot = PropSlot::Data(val);
                        return Ok(());
                    }
                }
            }
        }
        let this = self.effective_class_this(id);
        match own {
            OwnSet::None => {}
            OwnSet::Accessor(set) => return self.call_setter(this, set, val, name),
            OwnSet::Hook(existing) => {
                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &existing) {
                    let sel = pthis.unwrap_or(this);
                    return legacy::call_legacy_property_set(self, &pctx, sel, val);
                }
                if let Value::Object(pid) = &existing {
                    if self.is_property_object(*pid) {
                        let sel = self.property_object_this(*pid).unwrap_or(this);
                        return self.property_object_set(*pid, sel, val);
                    }
                }
                if let Some(o) = self.arena.get_mut(id) {
                    if let Some(slot) = o.props.get_mut(name) {
                        *slot = PropSlot::Data(val);
                    }
                }
                return Ok(());
            }
        }
        if let Some(hit) = self.resolve_member(id, name)? {
            match hit.slot {
                PropSlot::Accessor { set, .. } => {
                    return self.call_setter(this, set, val, name);
                }
                PropSlot::Data(existing) => {
                    if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &existing) {
                        let sel = pthis.unwrap_or(this);
                        return legacy::call_legacy_property_set(self, &pctx, sel, val);
                    }
                    if let Value::Object(pid) = &existing {
                        if self.is_property_object(*pid) {
                            let sel = self.property_object_this(*pid).unwrap_or(this);
                            return self.property_object_set(*pid, sel, val);
                        }
                    }
                    // Inherited non-accessor data value: property assignment
                    // creates/updates an own member on the instance.
                    if let Some(o) = self.arena.get_mut(id) {
                        match o.props.get_mut(name) {
                            Some(slot) => *slot = PropSlot::Data(val),
                            None => {
                                o.props.insert(name.to_string(), PropSlot::Data(val));
                            }
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.missing_set(id, name, val.clone())? {
            return Ok(());
        }
        if let Some(o) = self.arena.get_mut(id) {
            match o.props.get_mut(name) {
                Some(slot) => *slot = PropSlot::Data(val),
                None => {
                    o.props.insert(name.to_string(), PropSlot::Data(val));
                }
            }
        }
        Ok(())
    }

    /// Call the TJS2 "missing" method for a property get (returns None when
    /// the hook is disabled or reports failure).
    pub(crate) fn missing_get(&mut self, id: ObjId, name: &str) -> Result<Option<Value>, TjsThrow> {
        if !self.call_missing.contains(&id) || self.missing_busy.contains(&id) {
            return Ok(None);
        }
        if self.resolve_member(id, "missing")?.is_none() {
            return Ok(None);
        }
        self.missing_busy.insert(id);
        let prop = self.new_simple_prop(Value::Void);
        let r = self.call_method(
            Value::Object(id),
            "missing",
            vec![
                Value::Integer(0),
                Value::string(name.to_string()),
                Value::Object(prop),
            ],
        );
        self.missing_busy.remove(&id);
        let v = r?;
        if ops::truthy(&v) {
            Ok(Some(self.simple_prop_get(prop).unwrap_or(Value::Void)))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn missing_set(&mut self, id: ObjId, name: &str, val: Value) -> Result<bool, TjsThrow> {
        if !self.call_missing.contains(&id) || self.missing_busy.contains(&id) {
            return Ok(false);
        }
        if self.resolve_member(id, "missing")?.is_none() {
            return Ok(false);
        }
        self.missing_busy.insert(id);
        let prop = self.new_simple_prop(val);
        let r = self.call_method(
            Value::Object(id),
            "missing",
            vec![
                Value::Integer(1),
                Value::string(name.to_string()),
                Value::Object(prop),
            ],
        );
        self.missing_busy.remove(&id);
        let v = r?;
        Ok(ops::truthy(&v))
    }

    pub(crate) fn new_simple_prop(&mut self, value: Value) -> ObjId {
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &SIMPLE_PROP_CLASS,
            state: Box::new(SimplePropState { value }),
        });
        self.alloc_obj(ScriptObject::native(store))
    }

    pub(crate) fn simple_prop_get(&self, id: ObjId) -> Option<Value> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .find::<SimplePropState>()
                .map(|s| s.value.clone()),
            _ => None,
        }
    }

    pub(crate) fn simple_prop_set(&mut self, id: ObjId, value: Value) -> bool {
        match self.arena.get_mut(id).map(|o| &mut o.data) {
            Some(ObjectData::Native(store)) => {
                if let Some(s) = store.find_mut::<SimplePropState>() {
                    s.value = value;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(crate) fn new_property_object(
        &mut self,
        get: Option<AccessorGetter>,
        set: Option<AccessorSetter>,
        this_obj: Option<ObjId>,
    ) -> ObjId {
        let state = PropertyObjectState {
            get,
            set,
            this_obj,
            canonical: None,
        };
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &PROPERTY_OBJ_CLASS,
            state: Box::new(state),
        });
        self.alloc_obj(ScriptObject::native(store))
    }

    pub(crate) fn property_object_state(&self, id: ObjId) -> Option<PropertyObjectState> {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store.find::<PropertyObjectState>().copied(),
            _ => None,
        }
    }

    pub(crate) fn is_property_object(&self, id: ObjId) -> bool {
        self.property_object_state(id).is_some()
    }

    pub(crate) fn property_object_this(&self, id: ObjId) -> Option<ObjId> {
        self.property_object_state(id).and_then(|s| s.this_obj)
    }

    /// Clone a property object with a new bound `ObjThis` (reference
    /// `ChangeClosureObjThis` / `incontextof`).
    pub(crate) fn bind_property_this(&mut self, id: ObjId, context: Option<ObjId>) -> Value {
        let Some(st) = self.property_object_state(id) else {
            return Value::Object(id);
        };
        let canonical = st.canonical.or(Some(id));
        let state = PropertyObjectState {
            get: st.get,
            set: st.set,
            this_obj: context,
            canonical,
        };
        let mut store = NativeStore::new();
        store.components.push(NativeComponent {
            class: &PROPERTY_OBJ_CLASS,
            state: Box::new(state),
        });
        Value::Object(self.alloc_obj(ScriptObject::native(store)))
    }

    pub(crate) fn property_object_get(
        &mut self,
        id: ObjId,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        let sel = st.this_obj.unwrap_or(caller_this);
        match st.get {
            Some(g) => self.call_getter(sel, Some(g)),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    pub(crate) fn property_object_set(
        &mut self,
        id: ObjId,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let Some(st) = self.property_object_state(id) else {
            return Err(TjsThrow::error("object is not a property"));
        };
        let sel = st.this_obj.unwrap_or(caller_this);
        match st.set {
            Some(s) => self.call_setter(sel, Some(s), val, "property"),
            None => Err(TjsThrow::error("access denied")),
        }
    }

    /// Raw value of an accessor slot for `&obj.prop` / `TJS_IGNOREPROP` reads.
    /// Instance members carry `ObjThis` bound to the instance; class-object
    /// members stay unbound like the reference member table.
    pub(crate) fn accessor_raw_value(
        &mut self,
        receiver: ObjId,
        get: Option<AccessorGetter>,
        set: Option<AccessorSetter>,
    ) -> Value {
        let this_obj = if self.is_class_object(receiver) {
            None
        } else {
            Some(receiver)
        };
        Value::Object(self.new_property_object(get, set, this_obj))
    }

    /// `GETP`: default property get (`*value`).
    pub(crate) fn default_prop_get_value(
        &mut self,
        value: &Value,
        caller_this: ObjId,
    ) -> Result<Value, TjsThrow> {
        let selected = legacy::closure_bound_this(self, value).unwrap_or(caller_this);
        match value {
            Value::Object(id) => {
                if let Some(v) = self.simple_prop_get(*id) {
                    return Ok(v);
                }
                if let Some((ctx, pthis)) = legacy::legacy_property_getter_info(self, value) {
                    return legacy::call_legacy_property_get(self, &ctx, pthis.unwrap_or(selected));
                }
                if let Some(st) = self.property_object_state(*id) {
                    let sel = st.this_obj.unwrap_or(selected);
                    return match st.get {
                        Some(g) => self.call_getter(sel, Some(g)),
                        None => Err(TjsThrow::error("access denied")),
                    };
                }
                Err(TjsThrow::error("Not a function or invalid method/property type"))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            Value::String(s) => Ok(Value::string(s.as_ref())),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    /// `SETP`: default property set (`*value = new_value`).
    pub(crate) fn default_prop_set_value(
        &mut self,
        target: &Value,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        let selected = legacy::closure_bound_this(self, target).unwrap_or(caller_this);
        match target {
            Value::Object(id) => {
                if self.simple_prop_set(*id, val.clone()) {
                    return Ok(());
                }
                if let Some((ctx, pthis)) = legacy::legacy_property_getter_info(self, target) {
                    return legacy::call_legacy_property_set(
                        self,
                        &ctx,
                        pthis.unwrap_or(selected),
                        val,
                    );
                }
                if let Some(st) = self.property_object_state(*id) {
                    let sel = st.this_obj.unwrap_or(selected);
                    return match st.set {
                        Some(s) => self.call_setter(sel, Some(s), val, "property"),
                        None => Err(TjsThrow::error("access denied")),
                    };
                }
                Err(TjsThrow::error("Not a function or invalid method/property type"))
            }
            Value::Null => Err(TjsThrow::error("null access")),
            other => Err(legacy::convert_error(other, "Object")),
        }
    }

    pub fn set_prop_value(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
    ) -> Result<(), TjsThrow> {
        match target {
            Value::Object(id) => self.set_on_object(*id, name, val),
            _ => Err(TjsThrow::error(format!(
                "cannot set property '{}' on a non-object",
                name
            ))),
        }
    }

    pub fn get_index(&mut self, receiver: &Value, idx: &Value) -> Result<Value, TjsThrow> {
        match receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Value::Integer(n) = idx {
                    if let Some(len) = self.array_len_of(id) {
                        let i = if *n < 0 { len as i64 + *n } else { *n };
                        if i < 0 || i as usize >= len {
                            return Ok(Value::Void);
                        }
                        if let Some(v) = self.array_get_exact(id, i as usize) {
                            return Ok(v);
                        }
                    }
                }
                if let Some(f) = self.find_class_ops(id, |o| o.get_index) {
                    return f(self, id, idx);
                }
                let key = ops::to_string(idx);
                self.get_prop_value(receiver, &key)
            }
            Value::String(s) => {
                if let Some(i) = index_to_usize(idx) {
                    Ok(s.chars()
                        .nth(i)
                        .map(|c| Value::string(c.to_string()))
                        .unwrap_or(Value::Void))
                } else {
                    Ok(Value::Void)
                }
            }
            Value::Octet(b) => {
                let n = match idx {
                    Value::Integer(i) => *i,
                    Value::Real(r) => *r as i64,
                    Value::String(s) => {
                        let t: &str = s;
                        if t.as_bytes().first().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            octet_atoi(t)
                        } else if t == "length" {
                            return Ok(Value::Integer(b.len() as i64));
                        } else {
                            return Err(TjsThrow::error(format!("member '{}' not found", t)));
                        }
                    }
                    _ => return Err(TjsThrow::error("invalid index")),
                };
                if n < 0 || n as usize >= b.len() {
                    Err(TjsThrow::error("range error"))
                } else {
                    Ok(Value::Integer(b[n as usize] as i64))
                }
            }
            _ => Ok(Value::Void),
        }
    }

    pub fn set_index(&mut self, target: &Value, idx: &Value, val: Value) -> Result<(), TjsThrow> {
        let id = match target {
            Value::Object(id) => *id,
            _ => return Err(TjsThrow::error("cannot set index on a non-object")),
        };
        self.ensure_valid(id)?;
        if let Value::Integer(n) = idx {
            if let Some(len) = self.array_len_of(id) {
                let i = if *n < 0 { len as i64 + *n } else { *n };
                if i < 0 {
                    return Err(TjsThrow::error(format!(
                        "Member \"{}\" does not exist",
                        ops::to_string(idx)
                    )));
                }
                if self.array_set_exact(id, i as usize, val) {
                    return Ok(());
                }
                return Ok(());
            }
        }
        if let Some(f) = self.find_class_ops(id, |o| o.set_index) {
            return f(self, id, idx, val);
        }
        let key = ops::to_string(idx);
        self.set_prop_value(target, &key, val)
    }

    // ---- execution --------------------------------------------------------

    /// Run the program entry point and return its completion value.
    pub fn run(&mut self) -> Result<Value, TjsThrow> {
        let entry = self
            .program
            .function(self.program.entry)
            .ok_or_else(|| TjsThrow::error("internal error: missing entry function"))?;
        let globals = self.globals;
        self.invoke(&entry, Some(globals), None, Vec::new(), None)
    }

    fn invoke(
        &mut self,
        proto: &Rc<FunctionProto>,
        this_obj: Option<ObjId>,
        super_class: Option<ObjId>,
        args: Vec<Value>,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        match self.invoke_inner(proto, this_obj, super_class, args, closure_self) {
            Ok(v) => Ok(v),
            Err(e) => Err(e.with_frame(&proto.name)),
        }
    }

    fn recycle_args(&mut self, mut args: Vec<Value>) {
        if args.capacity() <= 32 && self.arg_pool.len() < 64 {
            args.clear();
            self.arg_pool.push(args);
        }
    }

    pub(crate) fn recycle_legacy_slots(&mut self, mut slots: Vec<Option<i32>>) {
        if slots.capacity() <= 32 && self.legacy_slot_pool.len() < 64 {
            slots.clear();
            self.legacy_slot_pool.push(slots);
        }
    }

    fn invoke_inner(
        &mut self,
        proto: &Rc<FunctionProto>,
        this_obj: Option<ObjId>,
        super_class: Option<ObjId>,
        args: Vec<Value>,
        closure_self: Option<ObjId>,
    ) -> Result<Value, TjsThrow> {
        let mut frame = self.frame_pool.pop().unwrap_or_else(|| Frame {
            pc: 0,
            stack: Vec::with_capacity(8),
            locals: Vec::new(),
            this_obj: None,
            super_class: None,
            try_stack: Vec::new(),
            call_args: Vec::new(),
            unnamed_rest_base: 0,
            closure_self: None,
            ret: None,
        });
        frame.pc = 0;
        frame.stack.clear();
        frame.try_stack.clear();
        frame.ret = None;
        frame.locals.clear();
        let nlocals = proto.local_count as usize;
        if frame.locals.capacity() < nlocals {
            frame.locals.reserve(nlocals);
        }
        frame.locals.resize(nlocals, Value::Void);
        let nparams = proto.params.len().min(nlocals);
        for i in 0..nparams {
            if let Some(a) = args.get(i) {
                frame.locals[i] = a.clone();
            }
        }
        if let Some(cp) = proto.collapse_param {
            let start = cp as usize;
            let tail: Vec<Value> = if start < args.len() {
                args[start..].to_vec()
            } else {
                Vec::new()
            };
            let arr = crate::array::new_array_object(self, tail);
            if let Some(slot) = frame.locals.get_mut(cp as usize) {
                *slot = Value::Object(arr);
            }
        }
        frame.this_obj = this_obj;
        frame.super_class = super_class;
        frame.unnamed_rest_base = proto.unnamed_rest_base;
        frame.closure_self = closure_self;
        frame.call_args = args;
        let this_id = this_obj.unwrap_or(self.globals);
        self.current_this.push(this_id);
        self.trace_stack.push(TraceFrame::Proto(proto.clone()));
        let result = self.run_frame(proto, &mut frame);
        self.trace_stack.pop();
        self.current_this.pop();
        // Recycle the frame's heap buffers for the next call.
        frame.stack.clear();
        frame.locals.clear();
        frame.try_stack.clear();
        frame.this_obj = None;
        frame.super_class = None;
        frame.closure_self = None;
        frame.ret = None;
        if frame.call_args.capacity() <= 32 && self.arg_pool.len() < 64 {
            let mut a = std::mem::take(&mut frame.call_args);
            a.clear();
            self.arg_pool.push(a);
        } else {
            frame.call_args.clear();
        }
        self.frame_pool.push(frame);
        result
    }

    /// Enable the TJS2 "missing" member hook on `id`.
    pub fn enable_call_missing(&mut self, id: ObjId) {
        self.call_missing.insert(id);
    }

    /// Native-code default property assignment (`*obj = val`); lets custom
    /// `missing` hooks return a value through the property proxy object.
    pub fn set_default_prop(
        &mut self,
        target: &Value,
        caller_this: ObjId,
        val: Value,
    ) -> Result<(), TjsThrow> {
        self.default_prop_set_value(target, caller_this, val)
    }

    /// Current script stack trace (Scripts.getTraceString semantics).
    pub fn get_trace_string(&self, limit: i64) -> String {
        let n = self.trace_stack.len();
        let take = if limit <= 0 {
            n
        } else {
            (limit as usize).min(n)
        };
        let start = n - take;
        self.trace_stack[start..]
            .iter()
            .rev()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn run_frame(&mut self, proto: &Rc<FunctionProto>, frame: &mut Frame) -> Result<Value, TjsThrow> {
        #[inline(always)]
        fn stack_pop(stack: &mut Vec<Value>) -> Result<Value, TjsThrow> {
            stack
                .pop()
                .ok_or_else(|| TjsThrow::error("internal error: operand stack underflow"))
        }
        #[inline(always)]
        fn fast_truthy(v: &Value) -> bool {
            match v {
                Value::Void | Value::Null => false,
                Value::Integer(i) => *i != 0,
                Value::Real(r) => *r != 0.0 && !r.is_nan(),
                Value::Object(_) | Value::Octet(_) => true,
                Value::String(_) => ops::truthy(v),
            }
        }
        loop {
            if frame.pc >= proto.code.len() {
                return Ok(Value::Void);
            }
            let op = &proto.code[frame.pc];
            // Fast inline dispatch for the most frequent simple instructions:
            // avoids the call/Result round-trip of exec_op in tight loops.
            match op {
                Op::ConstInt(v) => {
                    frame.stack.push(Value::Integer(*v));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstReal(v) => {
                    frame.stack.push(Value::Real(*v));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstStr(s) => {
                    frame.stack.push(Value::String(s.clone()));
                    frame.pc += 1;
                    continue;
                }
                Op::ConstVoid => {
                    frame.stack.push(Value::Void);
                    frame.pc += 1;
                    continue;
                }
                Op::ConstNull => {
                    frame.stack.push(Value::Null);
                    frame.pc += 1;
                    continue;
                }
                Op::Pop => {
                    stack_pop(&mut frame.stack)?;
                    frame.pc += 1;
                    continue;
                }
                Op::Dup => {
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::LoadLocal(slot) => {
                    let v = frame
                        .locals
                        .get(*slot as usize)
                        .cloned()
                        .unwrap_or(Value::Void);
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::StoreLocal(slot) => {
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    let idx = *slot as usize;
                    if idx >= frame.locals.len() {
                        frame.locals.resize(idx + 1, Value::Void);
                    }
                    frame.locals[idx] = v;
                    frame.pc += 1;
                    continue;
                }
                Op::LoadThis => {
                    let this_id = frame.this_id(self.globals);
                    frame.stack.push(Value::Object(this_id));
                    frame.pc += 1;
                    continue;
                }
                Op::LoadGlobal => {
                    frame.stack.push(Value::Object(self.globals));
                    frame.pc += 1;
                    continue;
                }
                Op::Jump(target) => {
                    frame.pc = *target as usize;
                    continue;
                }
                Op::JumpIfFalse(target) => {
                    let v = stack_pop(&mut frame.stack)?;
                    if !fast_truthy(&v) {
                        frame.pc = *target as usize;
                    } else {
                        frame.pc += 1;
                    }
                    continue;
                }
                Op::JumpIfTrue(target) => {
                    let v = stack_pop(&mut frame.stack)?;
                    if fast_truthy(&v) {
                        frame.pc = *target as usize;
                    } else {
                        frame.pc += 1;
                    }
                    continue;
                }
                Op::Binary(bop) => {
                    let b = stack_pop(&mut frame.stack)?;
                    let a = stack_pop(&mut frame.stack)?;
                    let r = match (*bop, &a, &b) {
                        (BinOp::Add, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_add(*y))
                        }
                        (BinOp::Sub, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_sub(*y))
                        }
                        (BinOp::Mul, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_mul(*y))
                        }
                        (BinOp::BitAnd, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x & y)
                        }
                        (BinOp::BitOr, Value::Integer(x), Value::Integer(y)) => Value::Integer(x | y),
                        (BinOp::BitXor, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x ^ y)
                        }
                        (BinOp::Shl, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_shl((*y & 63) as u32))
                        }
                        (BinOp::Shr, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(x.wrapping_shr((*y & 63) as u32))
                        }
                        (BinOp::Ushr, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer(((*x as u64) >> ((*y & 63) as u32)) as i64)
                        }
                        (BinOp::StrictEq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x == y) as i64)
                        }
                        (BinOp::StrictNeq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x != y) as i64)
                        }
                        (BinOp::Lt, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x < y) as i64)
                        }
                        (BinOp::Le, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x <= y) as i64)
                        }
                        (BinOp::Gt, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x > y) as i64)
                        }
                        (BinOp::Ge, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((x >= y) as i64)
                        }
                        (BinOp::Eq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((*x as f64 == *y as f64) as i64)
                        }
                        (BinOp::Neq, Value::Integer(x), Value::Integer(y)) => {
                            Value::Integer((*x as f64 != *y as f64) as i64)
                        }
                        (BinOp::InstanceOf, _, _) => match self.instanceof_value(&a, &b) {
                            Ok(v) => v,
                            Err(throw) => {
                                self.dispatch_throw(proto, frame, throw)?;
                                continue;
                            }
                        },
                        _ => match ops::binary(*bop, &a, &b) {
                            Ok(v) => v,
                            Err(throw) => {
                                self.dispatch_throw(proto, frame, throw)?;
                                continue;
                            }
                        },
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Unary(uop) => {
                    let v = stack_pop(&mut frame.stack)?;
                    let r = match (uop, &v) {
                        (UnOp::Neg, Value::Integer(i)) => Value::Integer(i.wrapping_neg()),
                        (UnOp::Not, _) => Value::Integer(if fast_truthy(&v) { 0 } else { 1 }),
                        (UnOp::ToInt, Value::Integer(i)) => Value::Integer(*i),
                        (UnOp::ToNumber, Value::Integer(i)) => Value::Integer(*i),
                        _ => ops::unary(*uop, &v),
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Return => {
                    let v = frame.stack.pop().unwrap_or(Value::Void);
                    frame.ret = Some(v);
                    return Ok(frame.ret.take().unwrap_or(Value::Void));
                }
                Op::LoadThisMember(name) => {
                    let this_id = frame.this_id(self.globals);
                    let fast = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => match o.props.get(name) {
                            Some(PropSlot::Data(v)) if self.fast_member_readable(v) => {
                                Some(v.clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let v = match fast {
                        Some(v) => v,
                        None => match self.get_this_member(this_id, name) {
                            Ok(v) => v,
                            Err(t) => {
                                self.dispatch_throw(proto, frame, t)?;
                                continue;
                            }
                        },
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::StoreThisMember(name) => {
                    let this_id = frame.this_id(self.globals);
                    let fast_scalar = match self.arena.get(this_id) {
                        Some(o) if !o.invalidated => matches!(
                            o.props.get(name),
                            Some(PropSlot::Data(v)) if !matches!(v, Value::Object(_))
                        ),
                        _ => false,
                    };
                    if fast_scalar {
                        let v = frame
                            .stack
                            .last()
                            .cloned()
                            .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if let Some(PropSlot::Data(dv)) = o.props.get_mut(name) {
                                *dv = v;
                            }
                        }
                        frame.pc += 1;
                        continue;
                    }
                    let v = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                    let globals = self.globals;
                    let target = match self.resolve_member(this_id, name) {
                        Ok(Some(_)) => this_id,
                        Ok(None) => {
                            if this_id != globals {
                                match self.resolve_member(globals, name) {
                                    Ok(Some(_)) => globals,
                                    Ok(None) => {
                                        let t = TjsThrow::error(format!(
                                            "Member \"{}\" does not exist",
                                            name
                                        ));
                                        self.dispatch_throw(proto, frame, t)?;
                                        continue;
                                    }
                                    Err(t) => {
                                        self.dispatch_throw(proto, frame, t)?;
                                        continue;
                                    }
                                }
                            } else {
                                let t =
                                    TjsThrow::error(format!("Member \"{}\" does not exist", name));
                                self.dispatch_throw(proto, frame, t)?;
                                continue;
                            }
                        }
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    if let Err(t) = self.set_on_object(target, name, v) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.pc += 1;
                    continue;
                }
                Op::GetMember(name) => {
                    let recv = stack_pop(&mut frame.stack)?;
                    let v = match self.get_prop_value(&recv, name) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::SetMember(name) => {
                    let val = stack_pop(&mut frame.stack)?;
                    let obj = stack_pop(&mut frame.stack)?;
                    if let Err(t) = self.set_prop_value(&obj, name, val.clone()) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.stack.push(val);
                    frame.pc += 1;
                    continue;
                }
                Op::GetIndex => {
                    let idx = stack_pop(&mut frame.stack)?;
                    let recv = stack_pop(&mut frame.stack)?;
                    let v = match self.get_index(&recv, &idx) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(v);
                    frame.pc += 1;
                    continue;
                }
                Op::SetIndex => {
                    let val = stack_pop(&mut frame.stack)?;
                    let idx = stack_pop(&mut frame.stack)?;
                    let recv = stack_pop(&mut frame.stack)?;
                    if let Err(t) = self.set_index(&recv, &idx, val.clone()) {
                        self.dispatch_throw(proto, frame, t)?;
                        continue;
                    }
                    frame.stack.push(val);
                    frame.pc += 1;
                    continue;
                }
                Op::Call(argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let callee = stack_pop(&mut frame.stack)?;
                    let caller_this = self.caller_this();
                    let (r, writes) = match self.call_value_out(callee, Some(caller_this), args) {
                        Ok(r) => r,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let pc = frame.pc as u32;
                    apply_out_writes(proto, pc, frame, writes);
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::CallMethod(name, argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let recv = stack_pop(&mut frame.stack)?;
                    let (r, writes) = match self.call_method_out(recv, name, args) {
                        Ok(r) => r,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let pc = frame.pc as u32;
                    apply_out_writes(proto, pc, frame, writes);
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::New(argc) => {
                    let args = match self.take_call_args(frame, argc) {
                        Ok(a) => a,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    let callee = stack_pop(&mut frame.stack)?;
                    let r = match self.new_value(callee, args) {
                        Ok(v) => v,
                        Err(t) => {
                            self.dispatch_throw(proto, frame, t)?;
                            continue;
                        }
                    };
                    frame.stack.push(r);
                    frame.pc += 1;
                    continue;
                }
                Op::Throw => {
                    let v = stack_pop(&mut frame.stack)?;
                    let t = TjsThrow::from_value(v);
                    self.dispatch_throw(proto, frame, t)?;
                    continue;
                }
                Op::PushTry(idx) => {
                    frame.try_stack.push(*idx as usize);
                    frame.pc += 1;
                    continue;
                }
                Op::PopTry => {
                    frame.try_stack.pop();
                    frame.pc += 1;
                    continue;
                }
                _ => {}
            }
            match self.exec_op(proto, frame, op) {
                Ok(Flow::Next) => frame.pc += 1,
                Ok(Flow::Jump(target)) => frame.pc = target as usize,
                Ok(Flow::Return) => return Ok(frame.ret.take().unwrap_or(Value::Void)),
                Err(throw) => {
                    self.dispatch_throw(proto, frame, throw)?;
                }
            }
        }
    }

    /// Route a thrown value to the innermost try handler covering the current
    /// pc, or return it to the caller when unhandled.
    fn dispatch_throw(
        &mut self,
        proto: &FunctionProto,
        frame: &mut Frame,
        throw: TjsThrow,
    ) -> Result<(), TjsThrow> {
        while let Some(hi) = frame.try_stack.pop() {
            let h = &proto.handlers[hi];
            if frame.pc >= h.start as usize && frame.pc < h.end as usize {
                // Native / VM errors are delivered as Exception objects (with
                // message/trace); values explicitly thrown stay untouched.
                let caught = if throw.is_explicit() || matches!(throw.value(), Value::Object(_)) {
                    throw.value().clone()
                } else {
                    let msg = throw.message();
                    let trace = throw.trace_string();
                    Value::Object(crate::exception::new_exception_object(self, &msg, &trace))
                };
                frame.stack.push(caught);
                frame.pc = h.catch as usize;
                return Ok(());
            }
        }
        Err(throw)
    }

    fn exec_op(
        &mut self,
        proto: &FunctionProto,
        frame: &mut Frame,
        op: &Op,
    ) -> Result<Flow, TjsThrow> {
        match op {
            Op::ConstInt(v) => frame.stack.push(Value::Integer(*v)),
            Op::ConstReal(v) => frame.stack.push(Value::Real(*v)),
            Op::ConstStr(s) => frame.stack.push(Value::String(s.clone())),
            Op::ConstOctet(b) => frame.stack.push(Value::Octet(b.clone())),
            Op::ConstVoid => frame.stack.push(Value::Void),
            Op::ConstNull => frame.stack.push(Value::Null),

            Op::Pop => {
                pop(&mut frame.stack)?;
            }
            Op::Dup => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                frame.stack.push(v);
            }
            Op::Pick(n) => {
                let len = frame.stack.len();
                let idx = len
                    .checked_sub(1 + *n as usize)
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let v = frame.stack[idx].clone();
                frame.stack.push(v);
            }

            Op::LoadLocal(slot) => {
                let v = frame
                    .locals
                    .get(*slot as usize)
                    .cloned()
                    .unwrap_or(Value::Void);
                frame.stack.push(v);
            }
            Op::StoreLocal(slot) => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let idx = *slot as usize;
                if idx >= frame.locals.len() {
                    frame.locals.resize(idx + 1, Value::Void);
                }
                frame.locals[idx] = v;
            }
            Op::LoadThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let v = self.get_this_member(this_id, name)?;
                frame.stack.push(v);
            }
            Op::StoreThisMember(name) => {
                let v = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let this_id = frame.this_id(self.globals);
                if let Some(o) = self.arena.get_mut(this_id) {
                    if !o.invalidated {
                        if let Some(slot) = o.props.get_mut(name) {
                            if let PropSlot::Data(dv) = slot {
                                if !matches!(dv, Value::Object(_)) {
                                    *dv = v;
                                    return Ok(Flow::Next);
                                }
                            }
                        }
                    }
                }
                let globals = self.globals;
                let target = if self.resolve_member(this_id, name)?.is_some() {
                    this_id
                } else if this_id != globals && self.resolve_member(globals, name)?.is_some() {
                    globals
                } else {
                    return Err(TjsThrow::error(format!(
                        "Member \"{}\" does not exist",
                        name
                    )));
                };
                self.set_on_object(target, name, v)?;
            }
            Op::LoadThis => {
                let this_id = frame.this_id(self.globals);
                frame.stack.push(Value::Object(this_id));
            }
            Op::LoadGlobal => {
                frame.stack.push(Value::Object(self.globals));
            }
            Op::LoadSuper => {
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                frame.stack.push(Value::Object(sup));
            }
            Op::GetSuperMember => {
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let v = match self.resolve_member(sup, &name)? {
                    // Resolve through the super class object so class members
                    // stay unbound (ObjThis == NULL): `var c = super[name]; c(...)`
                    // must invoke on the caller's `this`, not capture the
                    // instance that performed the lookup (KAG's BaseConductor
                    // caches `super[clsnames[pos]]` as SuperConstructor).
                    Some(hit) => self.member_get(sup, hit)?,
                    // Plain instance fields live on the receiver, not on the
                    // class object; fall back to the receiver for `super.field`.
                    None => self.get_prop_value(&Value::Object(this_id), &name)?,
                };
                frame.stack.push(v);
            }
            Op::SetSuperMember => {
                let val = pop(&mut frame.stack)?;
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let mut setter = None;
                if let Some(hit) = self.resolve_member(sup, &name)? {
                    if let PropSlot::Accessor { set, .. } = hit.slot {
                        setter = Some(set);
                    }
                }
                if let Some(set) = setter {
                    self.call_setter(this_id, set, val.clone(), &name)?;
                } else {
                    self.set_on_object(this_id, &name, val.clone())?;
                }
                frame.stack.push(val);
            }

            Op::GetMember(name) => {
                let recv = pop(&mut frame.stack)?;
                let v = self.get_prop_value(&recv, name)?;
                frame.stack.push(v);
            }
            Op::SetMember(name) => {
                let val = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                self.set_prop_value(&obj, name, val.clone())?;
                frame.stack.push(val);
            }
            Op::GetIndex => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let v = self.get_index(&recv, &idx)?;
                frame.stack.push(v);
            }
            Op::SetIndex => {
                let val = pop(&mut frame.stack)?;
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                self.set_index(&recv, &idx, val.clone())?;
                frame.stack.push(val);
            }
            Op::DeleteMember(name) => {
                let obj = pop(&mut frame.stack)?;
                let deleted = self.delete_member(&obj, name);
                frame.stack.push(Value::bool(deleted));
            }
            Op::DeleteIndex => {
                let idx = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                let deleted = self.delete_index(&obj, &idx)?;
                frame.stack.push(Value::bool(deleted));
            }
            Op::DeleteThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let globals = self.globals;
                let mut deleted = false;
                if let Some(o) = self.arena.get_mut(this_id) {
                    deleted = o.props.remove(name).is_some();
                }
                if !deleted && this_id != globals {
                    if let Some(o) = self.arena.get_mut(globals) {
                        deleted = o.props.remove(name).is_some();
                    }
                }
                frame.stack.push(Value::bool(deleted));
            }
            Op::Invalidate => {
                let v = pop(&mut frame.stack)?;
                let r = self.invalidate_value(v)?;
                frame.stack.push(Value::bool(r));
            }
            Op::TypeOfMember(name) => {
                let recv = pop(&mut frame.stack)?;
                let r = match self.lookup_member_exist(&recv, name)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::TypeOfThisMember(name) => {
                let this_id = frame.this_id(self.globals);
                let r = match self.lookup_this_member_exist(this_id, name)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::TypeOfIndex => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let r = match self.lookup_index_exist(&recv, &idx)? {
                    Some(v) => Value::string(ops::type_of(&v)),
                    None => Value::string("undefined"),
                };
                frame.stack.push(r);
            }
            Op::SetMemberIgnore(name) => {
                let val = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                self.set_prop_ignore(&obj, name, val.clone())?;
                frame.stack.push(val);
            }
            Op::SetIndexIgnore => {
                let val = pop(&mut frame.stack)?;
                let idx = pop(&mut frame.stack)?;
                let obj = pop(&mut frame.stack)?;
                let key = ops::to_string(&idx);
                self.set_prop_ignore(&obj, &key, val.clone())?;
                frame.stack.push(val);
            }
            Op::StoreThisMemberIgnore(name) => {
                let val = frame
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let this_id = frame.this_id(self.globals);
                let obj = Value::Object(this_id);
                self.set_prop_ignore(&obj, name, val)?;
            }
            Op::GetMemberIgnore(name) => {
                let recv = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let v = self.raw_get_member(&recv, name, this_id)?;
                frame.stack.push(v);
            }
            Op::GetIndexIgnore => {
                let idx = pop(&mut frame.stack)?;
                let recv = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let v = self.raw_get_index(&recv, &idx, this_id)?;
                frame.stack.push(v);
            }
            Op::GetThisMemberIgnore(name) => {
                let this_id = frame.this_id(self.globals);
                let target = if this_id != self.globals
                    && self.resolve_member(this_id, name)?.is_none()
                {
                    self.globals
                } else {
                    this_id
                };
                let recv = Value::Object(target);
                let v = self.raw_get_member(&recv, name, this_id)?;
                frame.stack.push(v);
            }
            Op::DefaultPropGet => {
                let v = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                let r = self.default_prop_get_value(&v, this_id)?;
                frame.stack.push(r);
            }
            Op::DefaultPropSet => {
                let val = pop(&mut frame.stack)?;
                let target = pop(&mut frame.stack)?;
                let this_id = frame.this_id(self.globals);
                self.default_prop_set_value(&target, this_id, val.clone())?;
                frame.stack.push(val);
            }
            Op::IsValid => {
                let v = pop(&mut frame.stack)?;
                let r = self.is_valid_value(&v);
                frame.stack.push(Value::bool(r));
            }
            Op::Eval | Op::EvalVoid => {
                let v = pop(&mut frame.stack)?;
                let src = ops::to_string(&v);
                let this_id = frame.this_id(self.globals);
                let res = if src.is_empty() {
                    Value::Void
                } else if matches!(op, Op::Eval) {
                    self.eval_expression_with_this(&src, Some(this_id))?
                } else {
                    let _ = self.eval_source_with_this(&src, Some(this_id))?;
                    Value::Void
                };
                frame.stack.push(res);
            }
            Op::InContextOf => {
                let context = pop(&mut frame.stack)?;
                let callee = pop(&mut frame.stack)?;
                let r = self.bind_context(callee, context);
                frame.stack.push(r);
            }
            Op::DefineProperty(name, getter, setter) => {
                let mut get = None;
                if let Some(fi) = *getter {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property getter index")
                    })?;
                    let fo = FunctionObject {
                        code: FunctionCode::Stack(proto),
                        this_obj: None,
                        super_class: frame.super_class,
                        canonical: None,
                    };
                    let id = self.alloc_obj(ScriptObject::closure(fo));
                    get = Some(AccessorGetter::Script(id));
                }
                let mut set = None;
                if let Some(fi) = *setter {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property setter index")
                    })?;
                    let fo = FunctionObject {
                        code: FunctionCode::Stack(proto),
                        this_obj: None,
                        super_class: frame.super_class,
                        canonical: None,
                    };
                    let id = self.alloc_obj(ScriptObject::closure(fo));
                    set = Some(AccessorSetter::Script(id));
                }
                let this_id = frame.this_id(self.globals);
                let prop = self.new_property_object(get, set, Some(this_id));
                if let Some(o) = self.arena.get_mut(this_id) {
                    o.props
                        .insert(name.clone(), PropSlot::Data(Value::Object(prop)));
                }
            }

            Op::Unary(uop) => {
                let v = pop(&mut frame.stack)?;
                let r = ops::unary(*uop, &v);
                frame.stack.push(r);
            }
            Op::Binary(bop) => {
                let b = pop(&mut frame.stack)?;
                let a = pop(&mut frame.stack)?;
                let r = if *bop == BinOp::InstanceOf {
                    self.instanceof_value(&a, &b)?
                } else {
                    ops::binary(*bop, &a, &b)?
                };
                frame.stack.push(r);
            }

            Op::Jump(target) => return Ok(Flow::Jump(*target)),
            Op::JumpIfFalse(target) => {
                let v = pop(&mut frame.stack)?;
                if !ops::truthy(&v) {
                    return Ok(Flow::Jump(*target));
                }
            }
            Op::JumpIfTrue(target) => {
                let v = pop(&mut frame.stack)?;
                if ops::truthy(&v) {
                    return Ok(Flow::Jump(*target));
                }
            }

            Op::Call(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let callee = pop(&mut frame.stack)?;
                let caller_this = self.caller_this();
                let (r, writes) = self.call_value_out(callee, Some(caller_this), args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallMethod(name, argc) => {
                let args = self.take_call_args(frame, argc)?;
                let recv = pop(&mut frame.stack)?;
                let (r, writes) = self.call_method_out(recv, name, args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::CallSuperMethod(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let key = pop(&mut frame.stack)?;
                let name = ops::to_string(&key);
                let this_id = frame.this_id(self.globals);
                let sup = frame
                    .super_class
                    .ok_or_else(|| TjsThrow::error("cannot use 'super' outside a class"))?;
                let (r, writes) = self.call_super_method_out(sup, this_id, &name, args)?;
                let pc = frame.pc as u32;
                apply_out_writes(proto, pc, frame, writes);
                frame.stack.push(r);
            }
            Op::New(argc) => {
                let args = self.take_call_args(frame, argc)?;
                let callee = pop(&mut frame.stack)?;
                let r = self.new_value(callee, args)?;
                frame.stack.push(r);
            }
            Op::Return => {
                let v = frame.stack.pop().unwrap_or(Value::Void);
                frame.ret = Some(v);
                return Ok(Flow::Return);
            }
            Op::Throw => {
                let v = pop(&mut frame.stack)?;
                return Err(TjsThrow::from_value(v));
            }
            Op::PushTry(idx) => {
                frame.try_stack.push(*idx as usize);
            }
            Op::PopTry => {
                frame.try_stack.pop();
            }

            Op::MakeClosure(idx) => {
                let proto = self
                    .program
                    .function(*idx)
                    .ok_or_else(|| TjsThrow::error("internal error: bad function index"))?;
                // A named nested function declaration shares the closure
                // object pre-installed on the enclosing function object, so
                // properties set through either reference stay in sync
                // (reference context object identity).
                if let Some(self_id) = frame.closure_self {
                    let host = self.raw_host(self_id);
                    let outer_proto = match self.arena.get(host).map(|o| &o.data) {
                        Some(ObjectData::Closure(fo)) => match &fo.code {
                            FunctionCode::Stack(p) => Some(p.clone()),
                            FunctionCode::Legacy(_) => None,
                        },
                        _ => None,
                    };
                    if let Some(outer) = outer_proto {
                        if let Some((name, _)) =
                            outer.nested_decls.iter().find(|(_, fi)| fi == idx)
                        {
                            if let Some(PropSlot::Data(Value::Object(child))) =
                                self.arena.get(host).and_then(|o| o.props.get(name))
                            {
                                let child = *child;
                                frame.stack.push(Value::Object(child));
                                return Ok(Flow::Next);
                            }
                        }
                    }
                }
                let id = self.make_stack_closure(proto, frame.super_class);
                frame.stack.push(Value::Object(id));
            }
            Op::MakeClass(idx) => {
                let tpl = self.class_template(*idx)?;
                let base_count = tpl.base_count as usize;
                let mut bases: Vec<ObjId> = Vec::with_capacity(base_count);
                for _ in 0..base_count {
                    match pop(&mut frame.stack)? {
                        Value::Object(id) => bases.push(id),
                        _ => {
                            return Err(TjsThrow::error(format!(
                                "the expression after 'extends' must evaluate to an object (class {})",
                                tpl.name
                            )))
                        }
                    }
                }
                bases.reverse();
                let id = self.build_class_object(&tpl, bases)?;
                frame.stack.push(Value::Object(id));
            }
            Op::MakeClassDeferred(idx) => {
                let tpl = self.class_template(*idx)?;
                let id = self.build_class_object(&tpl, Vec::new())?;
                frame.stack.push(Value::Object(id));
            }
            Op::BindClassBases(count) => {
                let count = *count as usize;
                let mut bases: Vec<ObjId> = Vec::with_capacity(count);
                for _ in 0..count {
                    match pop(&mut frame.stack)? {
                        Value::Object(id) => bases.push(id),
                        _ => {
                            return Err(TjsThrow::error(
                                "the expression after 'extends' must evaluate to an object",
                            ))
                        }
                    }
                }
                bases.reverse();
                let class = pop(&mut frame.stack)?;
                let Value::Object(cid) = class else {
                    return Err(TjsThrow::error(
                        "cannot bind base classes: value is not a class object",
                    ));
                };
                self.bind_class_bases(cid, bases)?;
                frame.stack.push(Value::Object(cid));
            }
        }
        Ok(Flow::Next)
    }

    fn delete_member(&mut self, target: &Value, name: &str) -> bool {
        let Value::Object(id) = target else {
            return false;
        };
        if self.ensure_valid(*id).is_err() {
            return false;
        }
        match self.arena.get_mut(*id) {
            Some(o) => o.props.remove(name).is_some(),
            None => false,
        }
    }

    fn delete_index(&mut self, target: &Value, idx: &Value) -> Result<bool, TjsThrow> {
        let Value::Object(id) = target else {
            return Ok(false);
        };
        if self.ensure_valid(*id).is_err() {
            return Ok(false);
        }
        if let Some(f) = self.find_class_ops(*id, |o| o.delete_index) {
            return f(self, *id, idx);
        }
        let key = ops::to_string(idx);
        Ok(self
            .arena
            .get_mut(*id)
            .map(|o| o.props.remove(&key).is_some())
            .unwrap_or(false))
    }

    pub(crate) fn is_valid_value(&self, v: &Value) -> bool {
        match v {
            Value::Object(id) => self
                .arena
                .get(*id)
                .map(|o| !o.invalidated)
                .unwrap_or(false),
            _ => true,
        }
    }

    /// Public invalidation entry-point used by the runtime (native Window close).
    pub fn invalidate(&mut self, v: Value) -> Result<bool, TjsThrow> {
        self.invalidate_value(v)
    }

    pub(crate) fn invalidate_value(&mut self, v: Value) -> Result<bool, TjsThrow> {
        let Value::Object(id) = v else {
            return Ok(false);
        };
        let (already, invalidating) = match self.arena.get(id) {
            Some(o) => (o.invalidated, o.invalidating),
            None => return Ok(false),
        };
        if already {
            return Ok(false);
        }
        if invalidating {
            // Re-entrant invalidate from inside finalize: no-op success.
            return Ok(true);
        }
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidating = true;
        }
        let result = (|| -> Result<(), TjsThrow> {
            if let Some(hit) = self.resolve_member(id, "finalize")? {
                let f = self.member_get(id, hit)?;
                if !matches!(f, Value::Void) {
                    self.dict_global_fallback += 1;
                    let r = self.call_value(f, Some(id), Vec::new());
                    self.dict_global_fallback -= 1;
                    r?;
                }
            }
            // Native instance destructors (ClassInstances[i]->Invalidate()).
            let native_finalizers: Vec<fn(&mut Vm, ObjId)> = match self.arena.get(id) {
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
            for f in native_finalizers {
                f(self, id);
            }
            Ok(())
        })();
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidating = false;
        }
        result?;
        if let Some(o) = self.arena.get_mut(id) {
            o.invalidated = true;
            o.props.clear();
            o.bound = None;
            // Drop native resources (regex engine, array items, ...) eagerly
            // via Rust ownership instead of keeping C++-style manual frees.
            if matches!(o.data, ObjectData::Native(_)) {
                o.data = ObjectData::None;
            }
        }
        Ok(true)
    }

    fn bind_context(&mut self, callee: Value, context: Value) -> Value {
        let fid = match callee {
            Value::Object(id) => id,
            other => return other,
        };
        let this_obj = match context {
            Value::Object(cid) => Some(cid),
            _ => None,
        };
        if self.is_property_object(fid) {
            return self.bind_property_this(fid, this_obj);
        }
        let new_obj = match self.arena.get(fid).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => {
                let mut fo = fo.clone();
                if fo.canonical.is_none() {
                    fo.canonical = Some(fid);
                }
                fo.this_obj = this_obj;
                ScriptObject::closure(fo)
            }
            Some(ObjectData::Class(cd)) => {
                let mut cd = cd.clone();
                if cd.canonical.is_none() {
                    cd.canonical = Some(fid);
                }
                cd.this_obj = this_obj;
                ScriptObject::class(cd)
            }
            Some(ObjectData::NativeFunction { func, .. }) => {
                ScriptObject::native_function(*func, this_obj)
            }
            _ => return Value::Object(fid),
        };
        let nid = self.alloc_obj(new_obj);
        Value::Object(nid)
    }

    fn take_call_args(&mut self, frame: &mut Frame, argc: &Argc) -> Result<Vec<Value>, TjsThrow> {
        match argc {
            Argc::Count(n) => self.take_args(&mut frame.stack, *n),
            Argc::Omit => Ok(frame.call_args.clone()),
            Argc::Args(kinds) => {
                let stack_count = kinds
                    .iter()
                    .filter(|k| !matches!(k, CallArgKind::ExpandUnnamed))
                    .count();
                let start = frame
                    .stack
                    .len()
                    .checked_sub(stack_count)
                    .ok_or_else(|| TjsThrow::error("stack underflow"))?;
                let values = frame.stack.split_off(start);
                let mut out = Vec::new();
                let mut vi = 0usize;
                for k in kinds {
                    match k {
                        CallArgKind::Value => {
                            out.push(values[vi].clone());
                            vi += 1;
                        }
                        CallArgKind::ExpandArray => {
                            let v = &values[vi];
                            vi += 1;
                            if let Value::Object(id) = v {
                                if let Ok(st) =
                                    self.native_state::<crate::array::ArrayState>(*id)
                                {
                                    out.extend(st.items.iter().cloned());
                                }
                            }
                        }
                        CallArgKind::ExpandUnnamed => {
                            let base = frame.unnamed_rest_base as usize;
                            if base < frame.call_args.len() {
                                out.extend(frame.call_args[base..].iter().cloned());
                            }
                        }
                    }
                }
                Ok(out)
            }
        }
    }

    fn take_args(&mut self, stack: &mut Vec<Value>, argc: u32) -> Result<Vec<Value>, TjsThrow> {
        let n = argc as usize;
        let start = stack
            .len()
            .checked_sub(n)
            .ok_or_else(|| TjsThrow::error("stack underflow"))?;
        let mut out = self.arg_pool.pop().unwrap_or_default();
        out.clear();
        out.reserve(n);
        for i in start..stack.len() {
            out.push(std::mem::replace(&mut stack[i], Value::Void));
        }
        stack.truncate(start);
        Ok(out)
    }

    // ---- calls / construction --------------------------------------------

    pub fn call_value(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        Ok(self.call_value_out(callee, this, args)?.0)
    }

    fn invoke_native_with_out(
        &mut self,
        f: NativeMethodFn,
        this: ObjId,
        args: &[Value],
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let saved = std::mem::take(&mut self.native_out_writes);
        let r = f(self, this, args);
        let writes = std::mem::take(&mut self.native_out_writes);
        self.native_out_writes = saved;
        Ok((r?, writes))
    }

    pub(crate) fn call_value_out(
        &mut self,
        callee: Value,
        this: Option<ObjId>,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let id = match callee {
            Value::Object(id) => id,
            _ => return Err(TjsThrow::error("not a function")),
        };
        self.ensure_valid(id)?;
        enum Target {
            Stack(Rc<FunctionProto>, Option<ObjId>, Option<ObjId>),
            Legacy(Rc<LegacyContext>, Option<ObjId>, Option<ObjId>),
            Class(ClassData),
            Native(NativeMethodFn, Option<ObjId>),
        }
        let target = match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => match &fo.code {
                FunctionCode::Stack(proto) => {
                    Some(Target::Stack(proto.clone(), fo.this_obj, fo.super_class))
                }
                FunctionCode::Legacy(ctx) => {
                    Some(Target::Legacy(ctx.clone(), fo.this_obj, fo.canonical))
                }
            },
            Some(ObjectData::Class(cd)) => Some(Target::Class(cd.clone())),
            Some(ObjectData::NativeFunction { func, this_obj }) => {
                Some(Target::Native(*func, *this_obj))
            }
            _ => None,
        };
        match target {
            Some(Target::Stack(proto, bound_this, super_class)) => {
                let call_this = bound_this.or(this);
                let r = self.invoke(&proto, call_this, super_class, args, Some(id))?;
                Ok((r, Vec::new()))
            }
            Some(Target::Legacy(ctx, bound_this, canonical)) => {
                let call_this = bound_this.or(this);
                let self_obj = canonical.or(Some(id));
                let r = match ctx.context_type {
                    LegacyContextType::TopLevel => {
                        let t = call_this.or(Some(self.globals));
                        self.recycle_args(args);
                        legacy::exec_legacy(self, ctx, t, Vec::new(), 0, self_obj)?
                    }
                    LegacyContextType::Function
                    | LegacyContextType::ExprFunction
                    | LegacyContextType::PropertyGetter
                    | LegacyContextType::PropertySetter
                    | LegacyContextType::Class => {
                        legacy::exec_legacy(self, ctx, call_this, args, 0, self_obj)?
                    }
                    LegacyContextType::Property => {
                        return Err(TjsThrow::error("not a function"))
                    }
                    LegacyContextType::SuperClassGetter => {
                        self.recycle_args(args);
                        Value::Void
                    }
                };
                Ok((r, Vec::new()))
            }
            Some(Target::Class(cd)) => {
                // Calling a class object as a plain function does not create a
                // new instance: it initialises class members / native state on
                // the current `this` (legacy class inheritance idiom
                // `CHGTHIS base, this; CALL base`, and tTJSNativeClass::FuncCall
                // with membername == NULL).
                let this_id = cd.this_obj.or(this).unwrap_or(self.globals);
                let class_id = cd.canonical.unwrap_or(id);
                let real_cd = match self.arena.get(class_id).map(|o| &o.data) {
                    Some(ObjectData::Class(c)) => c.clone(),
                    _ => cd,
                };
                self.class_init_on_this(class_id, &real_cd, this_id)?;
                self.recycle_args(args);
                Ok((Value::Void, Vec::new()))
            }
            Some(Target::Native(func, bound)) => {
                let call_this = bound.or(this).unwrap_or(self.globals);
                let r = self.invoke_native_with_out(func, call_this, &args);
                self.recycle_args(args);
                r
            }
            None => {
                if let Some(f) = self.find_class_ops(id, |o| o.call) {
                    let r = f(self, id, this, args)?;
                    return Ok((r, Vec::new()));
                }
                Err(TjsThrow::error("not a function"))
            }
        }
    }

    pub fn call_method(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        Ok(self.call_method_out(receiver, name, args)?.0)
    }

    pub(crate) fn call_method_out(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        match &receiver {
            Value::Object(id) => {
                let id = *id;
                self.ensure_valid(id)?;
                if let Some(hit) = self.resolve_member(id, name)? {
                    return match hit.slot {
                        PropSlot::Data(v) => {
                            // A stored legacy property context acts like a
                            // callable property: invoke its getter and call the
                            // resulting value (TJSTryFuncCallViaPropGet).
                            if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                                let default_this = self.effective_class_this(id);
                                let prop_this = pthis.unwrap_or(default_this);
                                let f = legacy::call_legacy_property_get(self, &pctx, prop_this)?;
                                return self.call_value_out(f, Some(prop_this), args);
                            }
                            if let Value::Object(pid) = &v {
                                if self.is_property_object(*pid) {
                                    let default_this = if self.is_class_object(id) {
                                        self.effective_class_this(id)
                                    } else {
                                        id
                                    };
                                    let prop_this = self.property_object_this(*pid).unwrap_or(default_this);
                                    let f = self.property_object_get(*pid, prop_this)?;
                                    return self.call_value_out(f, Some(prop_this), args);
                                }
                            }
                            // A class object's member closures are unbound, so
                            // calling e.g. `global.Base.Base(...)` uses the
                            // caller's `this` (multiple-inheritance base
                            // constructor pattern).
                            let default_this = self.effective_class_this(id);
                            self.call_value_out(v, Some(default_this), args)
                        }
                        PropSlot::Accessor { get, .. } => match get {
                            Some(_) => {
                                let this = self.effective_class_this(id);
                                let v = self.call_getter(this, get)?;
                                self.call_value_out(v, Some(this), args)
                            }
                            None => Err(TjsThrow::error(format!(
                                "property '{}' is not callable",
                                name
                            ))),
                        },
                        PropSlot::NativeMethod(def) => match def.kind {
                            NativeMemberKind::Method(f) => {
                                let this = self.effective_class_this(id);
                                let r = self.invoke_native_with_out(f, this, &args);
                                self.recycle_args(args);
                                r
                            }
                            NativeMemberKind::Property { .. } => Err(TjsThrow::error(format!(
                                "property '{}' is not callable",
                                name
                            ))),
                        },
                        PropSlot::NativeCtor(def) => {
                            let f = def.construct.ok_or_else(|| {
                                TjsThrow::error(format!(
                                    "native class '{}' has no constructor",
                                    def.name
                                ))
                            })?;
                            let this = self.effective_class_this(id);
                            let r = self.invoke_native_with_out(f, this, &args);
                            self.recycle_args(args);
                            r
                        }
                    };
                }
                if self.call_missing.contains(&id) && !self.missing_busy.contains(&id) {
                    let missing_val = self.get_prop_value(&Value::Object(id), name)?;
                    if !missing_val.is_void() {
                        return self.call_value_out(missing_val, Some(id), args);
                    }
                }
                Err(TjsThrow::error(format!(
                    "property '{}' not found or not callable",
                    name
                )))
            }
            Value::String(s) => {
                let r = self.string_method(s.clone(), name, &args)?;
                self.recycle_args(args);
                Ok((r, Vec::new()))
            }
            Value::Integer(_) | Value::Real(_) => {
                let r = self.number_method(name, &receiver, args)?;
                Ok((r, Vec::new()))
            }
            Value::Octet(b) => {
                let r = self.octet_method(b.clone(), name, args)?;
                Ok((r, Vec::new()))
            }
            _ => Err(TjsThrow::error(format!(
                "cannot call method '{}' on this value",
                name
            ))),
        }
    }

    fn octet_method(
        &mut self,
        bytes: Rc<[u8]>,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        if name == "unpack" {
            if args.is_empty() {
                return Err(TjsThrow::error("unpack requires a template string"));
            }
            let Value::String(template) = &args[0] else {
                return Err(TjsThrow::error("unpack template must be a string"));
            };
            let items = crate::octpack::octet_unpack(template, &bytes)?;
            let id = crate::array::new_array_object(self, items);
            return Ok(Value::Object(id));
        }
        Err(TjsThrow::error(format!("member '{}' not found", name)))
    }

    fn call_super_method_out(
        &mut self,
        sup: ObjId,
        this: ObjId,
        name: &str,
        args: Vec<Value>,
    ) -> Result<(Value, Vec<(usize, Value)>), TjsThrow> {
        let hit_opt = self.resolve_member(sup, name)?;
        let hit = hit_opt
            .ok_or_else(|| TjsThrow::error(format!("super member '{}' not found", name)))?;
        match hit.slot {
            PropSlot::Data(v) => self.call_value_out(v, Some(this), args),
            PropSlot::Accessor { get, .. } => match get {
                Some(_) => {
                    let v = self.call_getter(this, get)?;
                    self.call_value_out(v, Some(this), args)
                }
                None => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeMethod(def) => match def.kind {
                NativeMemberKind::Method(f) => self.invoke_native_with_out(f, this, &args),
                NativeMemberKind::Property { .. } => Err(TjsThrow::error(format!(
                    "property '{}' is not callable",
                    name
                ))),
            },
            PropSlot::NativeCtor(def) => {
                let f = def
                    .construct
                    .ok_or_else(|| TjsThrow::error("native class has no constructor"))?;
                self.invoke_native_with_out(f, this, &args)
            }
        }
    }

    // ---- instanceof -------------------------------------------------------

    fn instanceof_value(&self, value: &Value, rhs: &Value) -> Result<Value, TjsThrow> {
        let name = match rhs {
            Value::String(s) => s.to_string(),
            Value::Object(id) => match self.arena.get(*id).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.name.clone(),
                _ => ops::to_string(rhs),
            },
            _ => ops::to_string(rhs),
        };
        Ok(Value::Integer(
            if self.is_instance_named(value, &name) { 1 } else { 0 },
        ))
    }

    fn is_instance_named(&self, value: &Value, name: &str) -> bool {
        if matches!(value, Value::Void) {
            return false;
        }
        if name == "Object" {
            return true;
        }
        match value {
            Value::Integer(_) | Value::Real(_) => name == "Number",
            Value::String(_) => name == "String",
            Value::Object(id) => {
                let Some(o) = self.arena.get(*id) else {
                    return false;
                };
                if o.class_names.iter().any(|n| n == name) {
                    return true;
                }
                match &o.data {
                    ObjectData::Closure(fo) => match &fo.code {
                        FunctionCode::Stack(_) => name == "Function",
                        FunctionCode::Legacy(ctx) => match ctx.context_type {
                            LegacyContextType::Function | LegacyContextType::ExprFunction => {
                                name == "Function"
                            }
                            LegacyContextType::Property => name == "Property",
                            LegacyContextType::Class => name == "Class",
                            _ => false,
                        },
                    },
                    ObjectData::NativeFunction { .. } => name == "Function",
                    ObjectData::Class(_) => {
                        name == "Class" || self.class_chain_has_name(*id, name)
                    }
                    ObjectData::Native(store) => {
                        if store.components.iter().any(|c| c.class.name == name) {
                            return true;
                        }
                        match o.meta {
                            Some(meta) => self.class_chain_has_name(meta, name),
                            None => false,
                        }
                    }
                    ObjectData::None => match o.meta {
                        Some(meta) => self.class_chain_has_name(meta, name),
                        None => false,
                    },
                }
            }
            _ => false,
        }
    }

    pub(crate) fn instanceof_named(&self, value: &Value, name: &str) -> bool {
        self.is_instance_named(value, name)
    }

    pub(crate) fn is_dictionary_object(&self, id: ObjId) -> bool {
        match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Native(store)) => store
                .components
                .iter()
                .any(|c| c.class.name == "Dictionary"),
            _ => false,
        }
    }

    pub(crate) fn is_legacy_proxy(&self, id: ObjId) -> bool {
        self.legacy_proxy == Some(id)
    }

    pub(crate) fn legacy_in_class_init(&self, id: ObjId) -> bool {
        self.legacy_class_init_insts.contains(&id)
    }

    /// Resolve only an object's own property (no meta/base/super chain).
    pub(crate) fn resolve_own_member(&mut self, start: ObjId, name: &str) -> Option<MemberHit> {
        let o = self.arena.get(start)?;
        let slot = o.props.get(name)?.clone();
        let from_class = matches!(o.data, ObjectData::Class(_))
            || self.is_legacy_class_ctx_data(&o.data);
        Some(MemberHit { slot, from_class })
    }

    pub(crate) fn legacy_proxy(&mut self) -> ObjId {
        if let Some(id) = self.legacy_proxy {
            return id;
        }
        let id = self.alloc_obj(ScriptObject::plain());
        self.legacy_proxy = Some(id);
        id
    }

    fn class_chain_has_name(&self, start: ObjId, name: &str) -> bool {
        let mut stack = vec![start];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cur) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            if visited.len() >= 256 {
                break;
            }
            visited.push(cur);
            let Some(o) = self.arena.get(cur) else {
                continue;
            };
            if let ObjectData::Class(cd) = &o.data {
                if cd.name == name {
                    return true;
                }
                if let Some(def) = cd.native {
                    if def.name == name {
                        return true;
                    }
                }
                for b in &cd.bases {
                    stack.push(*b);
                }
            }
        }
        false
    }

    /// Construct a new instance / call a constructor value (public wrapper for plugins).
    pub fn new_value(&mut self, callee: Value, args: Vec<Value>) -> Result<Value, TjsThrow> {
        let id = match callee {
            Value::Object(id) => id,
            _ => return Err(TjsThrow::error("not a constructor")),
        };
        enum Target {
            Closure(FunctionObject),
            Class,
            Native(NativeMethodFn),
        }
        let target = match self.arena.get(id).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => Some(Target::Closure(fo.clone())),
            Some(ObjectData::Class(_)) => Some(Target::Class),
            Some(ObjectData::NativeFunction { func, .. }) => Some(Target::Native(*func)),
            _ => None,
        };
        match target {
            Some(Target::Closure(fo)) => match fo.code.clone() {
                FunctionCode::Stack(proto) => {
                    let obj = self.alloc_obj(ScriptObject::plain());
                    let r = self.invoke(&proto, Some(obj), fo.super_class, args, Some(id))?;
                    if let Value::Object(rid) = r {
                        return Ok(Value::Object(rid));
                    }
                    Ok(Value::Object(obj))
                }
                FunctionCode::Legacy(ctx) => {
                    if ctx.context_type != LegacyContextType::Class {
                        return Err(TjsThrow::error("not a constructor"));
                    }
                    let class_obj = fo.canonical.unwrap_or(id);
                    let dsp = self.alloc_obj(ScriptObject::plain());
                    legacy::exec_legacy(self, ctx.clone(), Some(dsp), Vec::new(), 0, Some(class_obj))?;
                    // Constructor is the class context's member named after the
                    // class (looked up through the super class proxy if needed).
                    let ctor_name = ctx.name.clone();
                    if let Some(hit) = self.resolve_member(id, &ctor_name)? {
                        match hit.slot {
                            PropSlot::Data(v) => {
                                if let Some((pctx, pthis)) = legacy::legacy_property_getter_info(self, &v) {
                                    let prop_this = pthis.unwrap_or(dsp);
                                    let f = legacy::call_legacy_property_get(self, &pctx, prop_this)?;
                                    if !matches!(f, Value::Void) {
                                        let _ = self.call_value_out(f, Some(dsp), args)?;
                                    }
                                } else if let Value::Object(pid) = &v {
                                    if self.is_property_object(*pid) {
                                        let prop_this = self.property_object_this(*pid).unwrap_or(dsp);
                                        let f = self.property_object_get(*pid, prop_this)?;
                                        if !matches!(f, Value::Void) {
                                            let _ = self.call_value_out(f, Some(dsp), args)?;
                                        }
                                    } else if !matches!(v, Value::Null) {
                                        let _ = self.call_value_out(v, Some(dsp), args)?;
                                    }
                                } else if !matches!(v, Value::Null) {
                                    let _ = self.call_value_out(v, Some(dsp), args)?;
                                }
                            }
                            PropSlot::Accessor { get, .. } => {
                                let f = self.call_getter(dsp, get)?;
                                let _ = self.call_value_out(f, Some(dsp), args)?;
                            }
                            _ => {}
                        }
                    }
                    Ok(Value::Object(dsp))
                }
            },
            Some(Target::Class) => self.construct_class(id, args),
            Some(Target::Native(func)) => {
                let obj = self.alloc_obj(ScriptObject::plain());
                let r = func(self, obj, &args)?;
                if let Value::Object(rid) = r {
                    Ok(Value::Object(rid))
                } else {
                    Ok(Value::Object(obj))
                }
            }
            None => Err(TjsThrow::error("not a constructor")),
        }
    }

    /// Initialise legacy base classes on an existing instance, mirroring
    /// reference class-context prologue codegen `CHGTHIS base, %-1; CALL base`
    /// (see `tTJSInterCodeGen::CreateExtendsExprCode`). Mixed-in base classes
    /// compiled from runtime TJS source store field initialisers and member
    /// copying only in their legacy class contexts, so a derived class built
    /// by the stack compiler must execute those base contexts on the instance.
    fn init_legacy_bases_on_this(
        &mut self,
        bases: &[ObjId],
        this_id: ObjId,
        visited: &mut Vec<ObjId>,
    ) -> Result<(), TjsThrow> {
        for &b in bases {
            if visited.contains(&b) || visited.len() >= 256 {
                continue;
            }
            visited.push(b);
            enum Kind {
                Legacy(Rc<LegacyContext>, ObjId),
                Stack(ClassData),
            }
            let kind = match self.arena.get(b).map(|o| &o.data) {
                Some(ObjectData::Closure(fo)) => match &fo.code {
                    FunctionCode::Legacy(ctx)
                        if ctx.context_type == LegacyContextType::Class =>
                    {
                        Some(Kind::Legacy(ctx.clone(), fo.canonical.unwrap_or(b)))
                    }
                    _ => None,
                },
                Some(ObjectData::Class(scd)) => Some(Kind::Stack(scd.clone())),
                _ => None,
            };
            match kind {
                Some(Kind::Legacy(ctx, class_obj)) => {
                    legacy::exec_legacy(
                        self,
                        ctx,
                        Some(this_id),
                        Vec::new(),
                        0,
                        Some(class_obj),
                    )?;
                }
                Some(Kind::Stack(scd)) => {
                    self.init_legacy_bases_on_this(&scd.bases, this_id, visited)?;
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Copy class-defined members of a single stack-compiled class onto an
    /// instance, matching legacy class-context REGMEMBER semantics.
    fn copy_class_members_to(&mut self, cid: ObjId, this_id: ObjId) {
        let entries: Vec<(String, PropSlot)> = match self.arena.get(cid) {
            Some(o) => o
                .props
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            None => return,
        };
        for (name, slot) in entries {
            match slot {
                PropSlot::Data(v) => {
                    let bound = self.bind_member_value(this_id, v);
                    if let Some(o) = self.arena.get_mut(this_id) {
                        o.props.insert(name, PropSlot::Data(bound));
                    }
                }
                PropSlot::Accessor { .. } => {
                    if let Some(o) = self.arena.get_mut(this_id) {
                        o.props.remove(&name);
                    }
                }
                _ => {}
            }
        }
    }

    /// Register class members and run class-body initialisers base-first.
    /// Mirrors the reference layout: a base class registers its members and
    /// initialises its fields before the derived class registers its members
    /// (so derived accessors override base field values) and runs its own
    /// initialiser.
    fn init_stack_class_chain(&mut self, class_id: ObjId, this_id: ObjId) -> Result<(), TjsThrow> {
        fn walk(vm: &Vm, cid: ObjId, order: &mut Vec<ObjId>, visited: &mut Vec<ObjId>) {
            if visited.contains(&cid) || visited.len() >= 256 {
                return;
            }
            visited.push(cid);
            let bases: Vec<ObjId> = match vm.arena.get(cid).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.bases.clone(),
                _ => return,
            };
            for b in bases {
                walk(vm, b, order, visited);
            }
            order.push(cid);
        }
        let mut order = Vec::new();
        let mut visited = Vec::new();
        walk(self, class_id, &mut order, &mut visited);
        for cid in order {
            self.copy_class_members_to(cid, this_id);
            let init = match self.arena.get(cid).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => cd.init,
                _ => None,
            };
            let Some(id) = init else { continue };
            let fo = match self.arena.get(id).map(|o| &o.data) {
                Some(ObjectData::Closure(fo)) => fo.clone(),
                _ => continue,
            };
            if let FunctionCode::Stack(proto) = fo.code {
                self.invoke(&proto, Some(this_id), fo.super_class, Vec::new(), Some(id))?;
            }
        }
        Ok(())
    }

    /// Initialise class members / native instance state on an existing
    /// object (tTJSNativeClass::FuncCall(membername == NULL) and legacy
    /// `CHGTHIS base, this; CALL base` base-class initialisation).
    pub(crate) fn class_init_on_this(
        &mut self,
        class_id: ObjId,
        cd: &ClassData,
        this_id: ObjId,
    ) -> Result<(), TjsThrow> {
        self.ensure_valid(this_id)?;
        let mut resolved = Vec::new();
        self.ensure_stack_class_bases(class_id, this_id, &mut resolved)?;
        let updated = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(c)) => c.clone(),
            _ => cd.clone(),
        };
        let cd = &updated;
        let mut visited_bases = vec![class_id];
        self.init_legacy_bases_on_this(&cd.bases, this_id, &mut visited_bases)?;
        self.init_stack_class_chain(class_id, this_id)?;
        let mut native_defs: Vec<&'static NativeClassDef> = Vec::new();
        let mut fields: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        let mut stack: Vec<ObjId> = vec![class_id];
        let mut visited: Vec<ObjId> = Vec::new();
        while let Some(cid) = stack.pop() {
            if visited.contains(&cid) || visited.len() >= 256 {
                continue;
            }
            visited.push(cid);
            let Some(o) = self.arena.get(cid) else {
                continue;
            };
            if let ObjectData::Class(scd) = &o.data {
                names.push(scd.name.clone());
                fields.extend(scd.fields.iter().cloned());
                if let Some(def) = scd.native {
                    if !native_defs.iter().any(|d| std::ptr::eq(*d, def)) {
                        native_defs.push(def);
                    }
                }
                for b in &scd.bases {
                    stack.push(*b);
                }
            }
        }
        if !native_defs.is_empty() {
            if let Some(o) = self.arena.get_mut(this_id) {
                if matches!(o.data, ObjectData::None) {
                    o.data = ObjectData::Native(NativeStore::new());
                }
            }
            for def in native_defs.iter().rev() {
                let already = match self.arena.get(this_id).map(|o| &o.data) {
                    Some(ObjectData::Native(store)) => store
                        .components
                        .iter()
                        .any(|c| std::ptr::eq(c.class, *def)),
                    _ => false,
                };
                if !already {
                    if let Some(mk) = def.make_state {
                        let comp = NativeComponent {
                            class: def,
                            state: mk(),
                        };
                        if let Some(o) = self.arena.get_mut(this_id) {
                            if let ObjectData::Native(store) = &mut o.data {
                                store.components.push(comp);
                            }
                        }
                    }
                }
            }
        }
        if let Some(o) = self.arena.get_mut(this_id) {
            for name in names {
                if !o.class_names.contains(&name) {
                    o.class_names.push(name);
                }
            }
            for f in fields {
                o.props
                    .entry(f)
                    .or_insert(PropSlot::Data(Value::Void));
            }
            if o.meta.is_none() {
                o.meta = Some(class_id);
            }
        }
        if cd.native.is_none() {
            // A script class mixed into a legacy instance must become the
            // instance's meta class even if a native base already set it
            // (native base `FuncCall(NULL)` registers native state only).
            let target_meta = cd.canonical.unwrap_or(class_id);
            let current = self.arena.get(this_id).and_then(|o| o.meta);
            let current_native = current
                .and_then(|m| self.arena.get(m))
                .map(|o| matches!(&o.data, ObjectData::Class(c) if c.native.is_some()))
                .unwrap_or(false);
            if current != Some(target_meta) && (current.is_none() || current_native) {
                if let Some(o) = self.arena.get_mut(this_id) {
                    o.meta = Some(target_meta);
                }
            }
        }
        Ok(())
    }

    fn class_template(&self, idx: u32) -> Result<ClassTemplate, TjsThrow> {
        self.program
            .classes
            .get(idx as usize)
            .cloned()
            .ok_or_else(|| TjsThrow::error("internal error: bad class index"))
    }

    fn build_class_object(
        &mut self,
        tpl: &ClassTemplate,
        bases: Vec<ObjId>,
    ) -> Result<ObjId, TjsThrow> {
        let primary = bases.first().copied();
        let mut props: PropMap = PropMap::default();
        for (name, fi) in &tpl.methods {
            let proto = self.program.function(*fi).ok_or_else(|| {
                TjsThrow::error("internal error: bad method function index")
            })?;
            let fid = self.make_stack_closure(proto, primary);
            props.insert(name.clone(), PropSlot::Data(Value::Object(fid)));
        }
        for p in &tpl.properties {
            let get = match p.getter {
                Some(fi) => {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property getter index")
                    })?;
                    let id = self.make_stack_closure(proto, primary);
                    Some(AccessorGetter::Script(id))
                }
                None => None,
            };
            let set = match p.setter {
                Some(fi) => {
                    let proto = self.program.function(fi).ok_or_else(|| {
                        TjsThrow::error("internal error: bad property setter index")
                    })?;
                    let id = self.make_stack_closure(proto, primary);
                    Some(AccessorSetter::Script(id))
                }
                None => None,
            };
            props.insert(
                p.name.clone(),
                PropSlot::Accessor { get, set, is_static: false },
            );
        }
        let init = match tpl.init {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad class init index")
                })?;
                Some(self.make_stack_closure(proto, primary))
            }
            None => None,
        };
        let ctor = match tpl.ctor {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad constructor index")
                })?;
                // The constructor is an ordinary method named after the
                // class, so `super.BaseClassName(...)` can call it.
                let cid = self.make_stack_closure(proto.clone(), primary);
                let fo = FunctionObject {
                    code: FunctionCode::Stack(proto),
                    this_obj: None,
                    super_class: primary,
                    canonical: Some(cid),
                };
                props.insert(tpl.name.clone(), PropSlot::Data(Value::Object(cid)));
                Some(fo)
            }
            None => None,
        };
        let base_init = match tpl.base_init {
            Some(fi) => {
                let proto = self.program.function(fi).ok_or_else(|| {
                    TjsThrow::error("internal error: bad class base function index")
                })?;
                Some(self.make_stack_closure(proto, None))
            }
            None => None,
        };
        let bases_resolved = base_init.is_none();
        let cd = ClassData {
            name: tpl.name.clone(),
            bases,
            base_init,
            bases_resolved,
            bases_resolving: false,
            ctor,
            init,
            fields: tpl.fields.clone(),
            native: None,
            ops: &ClassOps::EMPTY,
            this_obj: None,
            canonical: None,
        };
        Ok(self.alloc_obj(ScriptObject {
            meta: None,
            props,
            data: ObjectData::Class(cd),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }))
    }

    fn bind_class_bases(&mut self, cid: ObjId, bases: Vec<ObjId>) -> Result<(), TjsThrow> {
        let primary = bases.first().copied();
        let mut child_ids: Vec<ObjId> = Vec::new();
        {
            let Some(o) = self.arena.get_mut(cid) else {
                return Err(TjsThrow::error(
                    "cannot bind base classes: invalid class object",
                ));
            };
            match &mut o.data {
                ObjectData::Class(cd) => {
                    cd.bases = bases;
                    if let Some(ctor) = &mut cd.ctor {
                        ctor.super_class = primary;
                    }
                    if let Some(init_id) = cd.init {
                        child_ids.push(init_id);
                    }
                }
                _ => {
                    return Err(TjsThrow::error(
                        "cannot bind base classes: value is not a class object",
                    ))
                }
            }
            collect_closure_children(&o.props, &mut child_ids);
        }
        let mut visited: Vec<ObjId> = vec![cid];
        while let Some(id) = child_ids.pop() {
            if visited.contains(&id) {
                continue;
            }
            visited.push(id);
            let mut next: Vec<ObjId> = Vec::new();
            if let Some(o) = self.arena.get_mut(id) {
                if let ObjectData::Closure(fo) = &mut o.data {
                    fo.super_class = primary;
                }
                collect_closure_children(&o.props, &mut next);
            }
            child_ids.extend(next);
        }
        Ok(())
    }

    fn make_stack_closure(
        &mut self,
        proto: Rc<FunctionProto>,
        super_class: Option<ObjId>,
    ) -> ObjId {
        let fo = FunctionObject {
            code: FunctionCode::Stack(proto.clone()),
            this_obj: None,
            super_class,
            canonical: None,
        };
        let id = self.alloc_obj(ScriptObject::closure(fo));
        for (name, child_idx) in proto.nested_decls.clone() {
            if let Some(child_proto) = self.program.function(child_idx) {
                let child_id = self.make_stack_closure(child_proto, super_class);
                if let Some(o) = self.arena.get_mut(id) {
                    o.props
                        .insert(name, PropSlot::Data(Value::Object(child_id)));
                }
            }
        }
        for p in proto.nested_props.clone() {
            let get = p
                .getter
                .and_then(|fi| self.make_property_part_closure(fi, super_class))
                .map(AccessorGetter::Script);
            let set = p
                .setter
                .and_then(|fi| self.make_property_part_closure(fi, super_class))
                .map(AccessorSetter::Script);
            let pid = self.new_property_object(get, set, None);
            if let Some(o) = self.arena.get_mut(id) {
                o.props
                    .insert(p.name, PropSlot::Data(Value::Object(pid)));
            }
        }
        id
    }

    fn make_property_part_closure(
        &mut self,
        fi: u32,
        super_class: Option<ObjId>,
    ) -> Option<ObjId> {
        let proto = self.program.function(fi)?;
        let fo = FunctionObject {
            code: FunctionCode::Stack(proto),
            this_obj: None,
            super_class,
            canonical: None,
        };
        Some(self.alloc_obj(ScriptObject::closure(fo)))
    }

    fn resolve_stack_class_bases(&mut self, class_id: ObjId, this_ctx: ObjId) -> Result<(), TjsThrow> {
        let base_init = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => {
                if cd.bases_resolving || cd.bases_resolved {
                    return Ok(());
                }
                cd.base_init
            }
            _ => None,
        };
        let Some(bid) = base_init else {
            return Ok(());
        };
        if let Some(ObjectData::Class(cd)) = self.arena.get_mut(class_id).map(|o| &mut o.data) {
            cd.bases_resolving = true;
        }
        let res = self.resolve_stack_class_bases_inner(class_id, bid, this_ctx);
        if let Some(ObjectData::Class(cd)) = self.arena.get_mut(class_id).map(|o| &mut o.data) {
            cd.bases_resolving = false;
            if res.is_ok() {
                cd.bases_resolved = true;
            }
        }
        res
    }

    fn resolve_stack_class_bases_inner(
        &mut self,
        class_id: ObjId,
        bid: ObjId,
        this_ctx: ObjId,
    ) -> Result<(), TjsThrow> {
        let fo = match self.arena.get(bid).map(|o| &o.data) {
            Some(ObjectData::Closure(fo)) => fo.clone(),
            _ => return Ok(()),
        };
        let FunctionCode::Stack(proto) = fo.code else {
            return Ok(());
        };
        let r = self.invoke(&proto, Some(this_ctx), None, Vec::new(), Some(bid))?;
        let items = match &r {
            Value::Object(aid) => self.array_items(*aid),
            _ => None,
        };
        let Some(items) = items else {
            return Err(TjsThrow::error(
                "the expression after 'extends' must evaluate to an object",
            ));
        };
        let mut bases: Vec<ObjId> = Vec::with_capacity(items.len());
        for v in items {
            match v {
                Value::Object(id) => bases.push(id),
                _ => {
                    return Err(TjsThrow::error(
                        "the expression after 'extends' must evaluate to an object",
                    ))
                }
            }
        }
        let same = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => cd.bases == bases,
            _ => true,
        };
        if !same {
            self.bind_class_bases(class_id, bases)?;
        }
        Ok(())    }

    fn ensure_class_bases_for_lookup(&mut self, start: ObjId) -> Result<(), TjsThrow> {
        let needs = match self.arena.get(start).map(|o| (&o.data, o.meta)) {
            Some((ObjectData::Class(cd), _)) => {
                cd.base_init.is_some() && !cd.bases_resolved && !cd.bases_resolving
            }
            Some((_, Some(m))) => matches!(
                self.arena.get(m).map(|o| &o.data),
                Some(ObjectData::Class(cd))
                    if cd.base_init.is_some() && !cd.bases_resolved && !cd.bases_resolving
            ),
            _ => false,
        };
        if !needs {
            return Ok(());
        }
        let target = match self.arena.get(start).map(|o| &o.data) {
            Some(ObjectData::Class(_)) => start,
            _ => self.arena.get(start).and_then(|o| o.meta).unwrap_or(start),
        };
        let mut visited = Vec::new();
        self.ensure_stack_class_bases(target, target, &mut visited)
    }

    fn ensure_stack_class_bases(
        &mut self,
        class_id: ObjId,
        this_ctx: ObjId,
        visited: &mut Vec<ObjId>,
    ) -> Result<(), TjsThrow> {
        if visited.contains(&class_id) || visited.len() >= 256 {
            return Ok(());
        }
        visited.push(class_id);
        let _ = this_ctx;
        self.resolve_stack_class_bases(class_id, class_id)?;
        let bases: Vec<ObjId> = match self.arena.get(class_id).map(|o| &o.data) {
            Some(ObjectData::Class(cd)) => cd.bases.clone(),
            _ => Vec::new(),
        };
        for b in bases {
            if matches!(
                self.arena.get(b).map(|o| &o.data),
                Some(ObjectData::Class(_))
            ) {
                self.ensure_stack_class_bases(b, this_ctx, visited)?;
            }
        }
        Ok(())
    }

        fn construct_class(
        &mut self,
        class_id: ObjId,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {
        if !matches!(
            self.arena.get(class_id).map(|o| &o.data),
            Some(ObjectData::Class(_))
        ) {
            return Err(TjsThrow::error("not a constructor"));
        }
        let inst = self.alloc_obj(ScriptObject {
            meta: Some(class_id),
            props: PropMap::default(),
            data: ObjectData::None,
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        });
        let mut base_visited = Vec::new();
        self.ensure_stack_class_bases(class_id, inst, &mut base_visited)?;
        let (own_fields, own_native, own_bases, ctor, class_name) =
            match self.arena.get(class_id).map(|o| &o.data) {
                Some(ObjectData::Class(cd)) => (
                    cd.fields.clone(),
                    cd.native,
                    cd.bases.clone(),
                    cd.ctor.clone(),
                    cd.name.clone(),
                ),
                _ => return Err(TjsThrow::error("not a constructor")),
            };
        let mut native_defs: Vec<&'static NativeClassDef> = Vec::new();
        let mut fields: Vec<String> = own_fields;
        let mut stack: Vec<ObjId> = own_bases.clone();
        if !own_bases.is_empty() {
            let mut visited: Vec<ObjId> = vec![class_id];
            while let Some(cid) = stack.pop() {
                if visited.contains(&cid) || visited.len() >= 256 {
                    continue;
                }
                visited.push(cid);
                let Some(o) = self.arena.get(cid) else {
                    continue;
                };
                if let ObjectData::Class(scd) = &o.data {
                    if let Some(def) = scd.native {
                        if !native_defs.iter().any(|d| d.name == def.name) {
                            native_defs.push(def);
                        }
                    }
                    fields.extend(scd.fields.iter().cloned());
                    for b in &scd.bases {
                        stack.push(*b);
                    }
                }
            }
        }
        if let Some(def) = own_native {
            if !native_defs.iter().any(|d| d.name == def.name) {
                native_defs.push(def);
            }
        }
        let mut store = NativeStore::new();
        for def in native_defs {
            if let Some(mk) = def.make_state {
                store.components.push(NativeComponent { class: def, state: mk() });
            }
        }
        let data = if store.components.is_empty() {
            ObjectData::None
        } else {
            ObjectData::Native(store)
        };
        let mut props: PropMap = PropMap::default();
        for f in fields {
            props.insert(f, PropSlot::Data(Value::Void));
        }
        if let Some(o) = self.arena.get_mut(inst) {
            o.props = props;
            o.data = data;
        }
        if !own_bases.is_empty() {
            let mut visited_bases = vec![class_id];
            self.init_legacy_bases_on_this(&own_bases, inst, &mut visited_bases)?;
        }
        self.init_stack_class_chain(class_id, inst)?;
        // The constructor member named after the class can be replaced at
        // runtime (e.g. PreRenderFontEx wraps KAGLayer.KAGLayer); honour the
        // current member rather than the definition-time closure.
        let ctor_prop = self
            .arena
            .get(class_id)
            .and_then(|o| o.props.get(&class_name).cloned());
        if let Some(PropSlot::Data(Value::Object(ctor_id))) = ctor_prop {
            let (r, _) = self.call_value_out(Value::Object(ctor_id), Some(inst), args)?;
            if let Value::Object(rid) = r {
                return Ok(Value::Object(rid));
            }
            return Ok(Value::Object(inst));
        }
        if let Some(fo) = ctor {
            if let FunctionCode::Stack(proto) = fo.code {
                let r = self.invoke(&proto, Some(inst), fo.super_class, args, None)?;
                if let Value::Object(rid) = r {
                    return Ok(Value::Object(rid));
                }
            }
        } else if let Some(def) = own_native {
            if let Some(ctor) = def.construct {
                let r = ctor(self, inst, &args)?;
                if let Value::Object(rid) = r {
                    return Ok(Value::Object(rid));
                }
            }
        }
        Ok(Value::Object(inst))
    }

    // ---- built-in methods on primitives -----------------------------------

    fn string_method(
        &mut self,
        s: Rc<str>,
        name: &str,
        args: &[Value],
    ) -> Result<Value, TjsThrow> {
        match name {
            "charAt" => {
                let i = args.first().map(ops::to_integer).unwrap_or(0);
                if i >= 0 {
                    if let Some(c) = s.chars().nth(i as usize) {
                        return Ok(Value::string(c.to_string()));
                    }
                }
                Ok(Value::string(""))
            }
            "charCodeAt" => {
                let i = args.first().map(ops::to_integer).unwrap_or(0);
                if i >= 0 {
                    if let Some(c) = s.chars().nth(i as usize) {
                        return Ok(Value::Integer(c as i64));
                    }
                }
                Ok(Value::Integer(0))
            }
            "indexOf" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                let start = args.get(1).map(ops::to_integer).unwrap_or(0).max(0) as usize;
                let byte_start = match char_byte_index(&s, start) {
                    Some(b) => b,
                    None => return Ok(Value::Integer(-1)),
                };
                let tail = &s[byte_start..];
                match tail.find(&sub) {
                    Some(byte_idx) => {
                        let rel = tail[..byte_idx].chars().count();
                        Ok(Value::Integer((start + rel) as i64))
                    }
                    None => Ok(Value::Integer(-1)),
                }
            }
            "substring" | "substr" => {
                // TJS2: substring/substr are identical: (start, count),
                // no negative indexing; out-of-range start or negative count
                // yields the empty string.
                let len = s.chars().count() as i64;
                let start = args.first().map(ops::to_integer).unwrap_or(0);
                if start < 0 || start >= len {
                    return Ok(Value::string(""));
                }
                let count = match args.get(1) {
                    Some(v) => {
                        let c = ops::to_integer(v);
                        if c < 0 {
                            return Ok(Value::string(""));
                        }
                        c.min(len - start)
                    }
                    None => len - start,
                };
                let out = if count == 0 {
                    String::new()
                } else {
                    let a = char_byte_index(&s, start as usize).unwrap_or(s.len());
                    let b = char_byte_index(&s, (start + count) as usize).unwrap_or(s.len());
                    s[a..b].to_string()
                };
                Ok(Value::string(out))
            }
            "slice" => {
                let len = s.chars().count() as i64;
                let mut a = args.first().map(ops::to_integer).unwrap_or(0);
                let mut b = args.get(1).map(ops::to_integer).unwrap_or(len);
                if a < 0 {
                    a = (len + a).max(0);
                }
                if b < 0 {
                    b = (len + b).max(0);
                }
                let a = a.clamp(0, len) as usize;
                let b = b.clamp(0, len) as usize;
                let out = if a < b {
                    let ba = char_byte_index(&s, a).unwrap_or(s.len());
                    let bb = char_byte_index(&s, b).unwrap_or(s.len());
                    s[ba..bb].to_string()
                } else {
                    String::new()
                };
                Ok(Value::string(out))
            }
            // Reference TJS2 (Kirikiri) only case-folds ASCII A-Z / a-z; full-width
            // Latin (e.g. Ａ) and other non-ASCII characters are left untouched.
            // Scripts key lookup tables with toLowerCase() and look them up by the
            // original full-width name (e.g. imagemulti.txt's ソフィーティアＡ).
            "toUpperCase" => Ok(Value::string(s.to_ascii_uppercase())),
            "toLowerCase" => Ok(Value::string(s.to_ascii_lowercase())),
            "trim" => Ok(Value::string(s.trim().to_string())),
            "sprintf" => {
                let out = crate::format::tjs_sprintf(&s, args);
                Ok(Value::string(out))
            }
            "escape" => {
                let mut out = String::new();
                for ch in s.chars() {
                    match ch {
                        '\x07' => out.push_str("\\a"),
                        '\x08' => out.push_str("\\b"),
                        '\x0c' => out.push_str("\\f"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        '\x0b' => out.push_str("\\v"),
                        '\\' => out.push_str("\\\\"),
                        '"' => out.push_str("\\\""),
                        '\'' => out.push_str("\\'"),
                        c if (c as u32) < 0x20 => out.push_str(&format!("\\x{:02x}", c as u32)),
                        c => out.push(c),
                    }
                }
                Ok(Value::string(out))
            }
            "reverse" => {
                let out: String = s.chars().rev().collect();
                Ok(Value::string(out))
            }
            "split" => {
                // string.split(pattern, reserved, purgeempty) delegates to
                // Array.split(pattern, string, reserved, purgeempty).
                if args.is_empty() {
                    return Err(TjsThrow::error("split requires a pattern"));
                }
                let pattern = args[0].clone();
                let reserved = args.get(1).cloned().unwrap_or(Value::Void);
                let purge = args.get(2).cloned().unwrap_or(Value::Void);
                let aid = crate::array::new_array_object(self, Vec::new());
                self.call_method(
                    Value::Object(aid),
                    "split",
                    vec![pattern, Value::string(s.to_string()), reserved, purge],
                )
            }
            "replace" => {
                if let Some(arg0 @ Value::Object(_)) = args.first() {
                    // string.replace(pattern, replacement) delegates to
                    // pattern.replace(string, replacement) (original TJS2).
                    let repl = args.get(1).cloned().unwrap_or(Value::Void);
                    return self.call_method(
                        arg0.clone(),
                        "replace",
                        vec![Value::string(s.to_string()), repl],
                    );
                }
                let from = args.first().map(ops::to_string).unwrap_or_default();
                let to = args.get(1).map(ops::to_string).unwrap_or_default();
                Ok(Value::string(s.replacen(from.as_str(), &to, 1)))
            }
            "startsWith" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                Ok(Value::bool(s.starts_with(sub.as_str())))
            }
            "endsWith" => {
                let sub = args.first().map(ops::to_string).unwrap_or_default();
                Ok(Value::bool(s.ends_with(sub.as_str())))
            }
            "repeat" => {
                let n = args.first().map(ops::to_integer).unwrap_or(0).max(0);
                let n = if n > 1_000_000 { 1_000_000 } else { n as usize };
                Ok(Value::string(s.repeat(n)))
            }
            "toString" => Ok(Value::String(s)),
            _ => Err(TjsThrow::error(format!(
                "string method '{}' is not supported",
                name
            ))),
        }
    }

    fn number_method(
        &mut self,
        name: &str,
        recv: &Value,
        args: Vec<Value>,
    ) -> Result<Value, TjsThrow> {        match name {
            "toString" => Ok(Value::string(ops::to_string(recv))),
            "toFixed" => {
                let digits = args
                    .first()
                    .map(ops::to_integer)
                    .unwrap_or(0)
                    .clamp(0, 20) as usize;
                let r = ops::to_real(recv);
                Ok(Value::string(format!("{:.*}", digits, r)))
            }
            _ => Err(TjsThrow::error(format!(
                "number method '{}' is not supported",
                name
            ))),
        }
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
