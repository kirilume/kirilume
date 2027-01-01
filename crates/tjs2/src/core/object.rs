//! Runtime objects stored inside the arena.
//!
//! The object model separates three concerns:
//! * **identity/state** — [`ScriptObject`]: `meta` (class object link), own
//!   property table [`PropSlot`] and internal payload [`ObjectData`];
//! * **behaviour / inheritance** — class objects carry [`ClassData`] (`name`,
//!   `super_class`, constructor, [`ClassOps`] hooks, native descriptor);
//!   member lookup walks `instance props -> meta class props -> super_class`;
//! * **exotic payloads** — [`ObjectData`] is just the closed set of internal
//!   slots (`None` / `Array` / `Closure` / `Class` / `Native` /
//!   `NativeFunction`), not a "kind" that dictates inheritance.
//!
//! TJS2 closures capture `this` (`ObjThis`), never a lexical environment.

use std::collections::HashMap;
use std::rc::Rc;

use crate::arena::ObjId;
use crate::fxhash::FxBuildHasher;
use crate::bytecode::FunctionProto;
use crate::legacy::LegacyContext;
use crate::native::{
    ClassOps, NativeClassDef, NativeGetterFn, NativeMemberDef, NativeMethodFn, NativeSetterFn,
    NativeStore,
};
use crate::value::Value;

/// Executable payload of a script function value.
#[derive(Clone)]
pub enum FunctionCode {
    /// Register bytecode produced by our compiler.
    Reg(Rc<FunctionProto>),
    /// Original TJS2 register-machine bytecode loaded from a `TJS2` file.
    Legacy(Rc<LegacyContext>),
}

/// A script function value: bytecode + bound `this` (the C++ `ObjThis`).
#[derive(Clone)]
pub struct FunctionObject {
    pub code: FunctionCode,
    pub this_obj: Option<ObjId>,
    /// `super` target: the primary base class of the class this function was
    /// defined in (inherited by nested closures). `None` outside classes.
    pub super_class: Option<ObjId>,
    /// For bound legacy-context wrappers: the canonical context object that
    /// owns the context's own property table (the reference VM keeps `ObjThis`
    /// in the variant closure, not on the dispatch object itself).
    pub canonical: Option<ObjId>,
}

/// Getter half of a property accessor: native function or script closure
/// object (looked up by `ObjId`).
#[derive(Clone, Copy)]
pub enum AccessorGetter {
    Native(NativeGetterFn),
    Script(ObjId),
}

/// Setter half of a property accessor.
#[derive(Clone, Copy)]
pub enum AccessorSetter {
    Native(NativeSetterFn),
    Script(ObjId),
}

/// One property entry on an object.
#[derive(Clone)]
pub enum PropSlot {
    /// Plain data value.
    Data(Value),
    /// Getter/setter accessor (native functions or script closures).
    Accessor {
        get: Option<AccessorGetter>,
        set: Option<AccessorSetter>,
        /// Native static property (mirrors `TJS_STATICMEMBER` on the class
        /// object): invisible through instances, accessible on the class.
        is_static: bool,
    },
    /// Class-level native method; calls go straight through the fn pointer.
    NativeMethod(&'static NativeMemberDef),
    /// Native constructor exposed as a class-named method (`super.Base(...)`).
    NativeCtor(&'static NativeClassDef),
}

/// Metadata of a class object (script class or native class).
#[derive(Clone)]
pub struct ClassData {
    pub name: String,
    /// Base class objects (`extends` results, source order; lookup checks the
    /// last base first like TJS2's superclass proxy; `super` uses the first).
    pub bases: Vec<ObjId>,
    /// Closure evaluating `extends` base expressions into an Array; run at
    /// class instantiation/call (reference class-context semantics).
    pub base_init: Option<ObjId>,
    /// Whether lazy bases have been resolved at least once (lookup path).
    pub bases_resolved: bool,
    /// Re-entrancy guard for lazy base evaluation.
    pub bases_resolving: bool,
    /// Synthesised script constructor (for script classes).
    pub ctor: Option<FunctionObject>,
    /// Class initialiser function (field initialisers and class-body
    /// statements) for stack-compiled classes; run base-first before `ctor`.
    pub init: Option<ObjId>,
    /// Instance fields initialised to `void` on construction.
    pub fields: Vec<String>,
    /// Set for native classes registered via `NativeClassDef`.
    pub native: Option<&'static NativeClassDef>,
    /// Exotic class-wide hooks.
    pub ops: &'static ClassOps,
    /// Closure `ObjThis` set by `CHGTHIS` on a class object (reference
    /// `tTJSVariantClosure::ChangeClosureObjThis`). A class object with a bound
    /// `this_obj` is a lightweight wrapper whose `canonical` points at the
    /// original class object holding the members.
    pub this_obj: Option<ObjId>,
    /// Original class object for a `CHGTHIS` wrapper.
    pub canonical: Option<ObjId>,
}

/// Internal payload ("exotic slots") of an object.
pub enum ObjectData {
    /// Plain object or class instance.
    None,
    Closure(FunctionObject),
    /// A class object (script or native).
    Class(Box<ClassData>),
    /// Instance of (or subclass of) a native class with attached state.
    Native(NativeStore),
    /// Standalone native function value (global functions, class methods read
    /// as values).
    NativeFunction {
        func: NativeMethodFn,
        this_obj: Option<ObjId>,
    },
    /// A self-bound object reference (reference `tTJSVariant(dsp, dsp)`, e.g.
    /// `Layer.font`): member lookups go through `meta` (the target) while
    /// property hooks run with the target as `this`.
    SelfBound(ObjId),
}

/// Cache key for lazily bound class member values on an instance.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundKey {
    Closure(ObjId),
    NativeMethod(usize),
    NativeCtor(usize),
}

/// Property table type used by [`ScriptObject`] (string key -> slot).
pub type PropMap = HashMap<String, PropSlot, FxBuildHasher>;

pub struct ScriptObject {
    /// The object's class object (instance -> class link).
    pub meta: Option<ObjId>,
    pub props: PropMap,
    pub data: ObjectData,
    /// Legacy `ClassInstanceInfo` names (`TJS_CII_ADD`), used by `instanceof`.
    pub class_names: Vec<String>,
    /// Set by `invalidate`; cleared props make the object unusable.
    pub invalidated: bool,
    /// Re-entrancy guard while `finalize` is running (original IsInvalidating).
    pub invalidating: bool,
    /// Cached bound member values (class closures / native methods read as
    /// values). Avoids allocating a fresh bound wrapper on every lookup.
    pub(crate) bound: Option<Box<Vec<(BoundKey, Value)>>>,
}

impl ScriptObject {
    pub fn plain() -> Self {
        ScriptObject {
            meta: None,
            props: PropMap::default(),
            data: ObjectData::None,
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }
    }

    pub fn closure(f: FunctionObject) -> Self {
        ScriptObject {
            meta: None,
            props: PropMap::default(),
            data: ObjectData::Closure(f),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }
    }

    pub fn class(cd: ClassData) -> Self {
        ScriptObject {
            meta: None,
            props: PropMap::default(),
            data: ObjectData::Class(Box::new(cd)),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }
    }

    pub fn native(store: NativeStore) -> Self {
        ScriptObject {
            meta: None,
            props: PropMap::default(),
            data: ObjectData::Native(store),
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }
    }

    pub fn native_function(func: NativeMethodFn, this_obj: Option<ObjId>) -> Self {
        ScriptObject {
            meta: None,
            props: PropMap::default(),
            data: ObjectData::NativeFunction { func, this_obj },
            class_names: Vec::new(),
            invalidated: false,
            invalidating: false,
            bound: None,
        }
    }
}
