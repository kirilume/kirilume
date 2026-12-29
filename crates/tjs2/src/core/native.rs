//! Native (Rust-implemented) class machinery.
//!
//! This is the extensibility layer that replaces the C++ `tTJSNativeClass` /
//! `tTJSNativeInstance` / `TJS_BEGIN_NATIVE_METHOD_DECL` machinery. A native
//! class is described by a static [`NativeClassDef`] table:
//!
//! * members are either methods or getter/setter properties (all plain Rust
//!   `fn` pointers — no `Box<dyn>` per method, no vtable, no FFI);
//! * per-instance state is an arbitrary `'static` Rust type stored as `Box<dyn Any>`
//!   stored in [`NativeStore`]
//!   components on `ObjectData::Native`;
//! * exotic behaviour (indexing, callable objects, computed members) is an
//!   optional [`ClassOps`] table, shared by the whole class;
//! * registration is pure Rust: `vm.register_native_class(&MY_CLASS)`.
//!
//! The `native_class!` macro (see below) removes the boilerplate.

use std::any::Any;
use std::collections::HashMap;

use crate::arena::ObjId;
use crate::error::TjsThrow;
use crate::value::Value;
use crate::vm::Vm;

/// Signature of a native method / constructor.
///
/// `this` is the receiver object (the instance for instance methods, the class
/// object for static methods, the global object for plain function calls).
pub type NativeMethodFn = fn(&mut Vm, ObjId, &[Value]) -> Result<Value, TjsThrow>;

/// Empty `finalize` method. Registered explicitly by TJS2 built-in classes
/// that define `TJS_DECL_EMPTY_FINALIZE_METHOD` and by ncbind-style classes
/// (reference `ncbRegistNativeClass::RegistBegin`).
pub fn empty_finalize(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

/// Signature of a native property getter.
pub type NativeGetterFn = fn(&mut Vm, ObjId) -> Result<Value, TjsThrow>;

/// Signature of a native property setter.
pub type NativeSetterFn = fn(&mut Vm, ObjId, Value) -> Result<(), TjsThrow>;

/// Member flags (mirrors `TJS_STATICMEMBER` / `TJS_HIDDENMEMBER`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MemberFlags {
    pub is_static: bool,
    pub hidden: bool,
}

impl MemberFlags {
    pub const NONE: MemberFlags = MemberFlags {
        is_static: false,
        hidden: false,
    };
    pub const STATIC: MemberFlags = MemberFlags {
        is_static: true,
        hidden: false,
    };
    pub const HIDDEN: MemberFlags = MemberFlags {
        is_static: false,
        hidden: true,
    };
}

#[derive(Clone, Copy)]
pub enum NativeMemberKind {
    Method(NativeMethodFn),
    Property {
        get: Option<NativeGetterFn>,
        set: Option<NativeSetterFn>,
    },
}

/// One entry of a native class's static member table.
#[derive(Clone, Copy)]
pub struct NativeMemberDef {
    pub name: &'static str,
    pub flags: MemberFlags,
    pub kind: NativeMemberKind,
}

/// Class-wide exotic behaviour hooks (mostly unused by plain native classes).
pub struct ClassOps {
    /// Dynamic/computed member lookup (checked after own properties miss).
    pub get_member: Option<fn(&mut Vm, ObjId, &str) -> Result<Option<Value>, TjsThrow>>,
    /// Integer/string indexing read hook (checked before own property lookup).
    pub get_index: Option<fn(&mut Vm, ObjId, &Value) -> Result<Value, TjsThrow>>,
    /// Integer/string indexing write hook.
    pub set_index: Option<fn(&mut Vm, ObjId, &Value, Value) -> Result<(), TjsThrow>>,
    /// Integer/string indexing delete hook.
    pub delete_index: Option<fn(&mut Vm, ObjId, &Value) -> Result<bool, TjsThrow>>,
    /// Call hook for non-closure, non-class objects.
    pub call: Option<fn(&mut Vm, ObjId, Option<ObjId>, Vec<Value>) -> Result<Value, TjsThrow>>,
}

impl ClassOps {
    pub const EMPTY: ClassOps = ClassOps {
        get_member: None,
        get_index: None,
        set_index: None,
        delete_index: None,
        call: None,
    };
}

/// Behaviour of a native-class instance state.
///
/// Per-instance state is stored type-erased in [`NativeStore`]; implementing
/// this trait keeps GC traversal a direct trait-object call instead of a
/// per-class `Any` downcast.
pub trait NativeState: Any {
    /// Push every object strongly referenced by this state into `out`.
    fn gc_children(&self, _out: &mut Vec<ObjId>) {}
}

impl NativeState for () {}

/// Static description of a native class.
pub struct NativeClassDef {
    pub name: &'static str,
    /// Native base class; `None` for a root native class.
    pub base: Option<&'static NativeClassDef>,
    /// Factory for the per-instance state (None = stateless native class).
    pub make_state: Option<fn() -> Box<dyn NativeState>>,
    /// Constructor callback, invoked by `new Class(...)` with the fresh
    /// instance (its native components are already attached).
    pub construct: Option<NativeMethodFn>,
    /// Destructor/invalidate callback (called by `invalidate`).
    pub finalize: Option<fn(&mut Vm, ObjId)>,
    /// Class-wide exotic behaviour hooks.
    pub ops: &'static ClassOps,
    /// Method / property table.
    pub members: &'static [NativeMemberDef],
}

/// Default state factory helper usable from `native_class!` in const context.
pub fn default_state<T: Default + NativeState>() -> Box<dyn NativeState> {
    Box::new(T::default())
}

/// One native interface component on an instance (mirrors one
/// `ClassInstances[ClassID]` slot of the original `tTJSCustomObject`).
pub struct NativeComponent {
    pub class: &'static NativeClassDef,
    pub state: Box<dyn NativeState>,
}

/// Per-instance native storage (usually exactly one component).
#[derive(Default)]
pub struct NativeStore {
    pub components: Vec<NativeComponent>,
}

impl NativeStore {
    pub fn new() -> Self {
        NativeStore {
            components: Vec::new(),
        }
    }

    pub fn find<T: NativeState>(&self) -> Option<&T> {
        for c in &self.components {
            let any: &dyn Any = c.state.as_ref();
            if let Some(t) = any.downcast_ref::<T>() {
                return Some(t);
            }
        }
        None
    }

    pub fn find_mut<T: NativeState>(&mut self) -> Option<&mut T> {
        for c in &mut self.components {
            let any: &mut dyn Any = c.state.as_mut();
            if let Some(t) = any.downcast_mut::<T>() {
                return Some(t);
            }
        }
        None
    }

    /// Trace all component states (`NativeState::gc_children`).
    pub fn gc_children(&self, out: &mut Vec<ObjId>) {
        for c in &self.components {
            c.state.gc_children(out);
        }
    }
}

/// Registry of registered native classes (name -> class definition / object).
#[derive(Default)]
pub struct ClassRegistry {
    pub classes: HashMap<&'static str, &'static NativeClassDef>,
}

impl ClassRegistry {
    pub fn new() -> Self {
        ClassRegistry::default()
    }

    pub fn register(&mut self, def: &'static NativeClassDef) {
        self.classes.insert(def.name, def);
    }

    pub fn find(&self, name: &str) -> Option<&'static NativeClassDef> {
        self.classes.get(name).copied()
    }
}

// ---------------------------------------------------------------------------
// `native_class!` macro
// ---------------------------------------------------------------------------

/// Helper used by [`native_class!`]; matches one parenthesised member entry.
#[macro_export]
#[doc(hidden)]
macro_rules! __tjs_native_member {
    (method $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::NONE,
            kind: $crate::NativeMemberKind::Method($func),
        }
    };
    (static method $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::STATIC,
            kind: $crate::NativeMemberKind::Method($func),
        }
    };
    (static getter $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::STATIC,
            kind: $crate::NativeMemberKind::Property {
                get: Some($func),
                set: None,
            },
        }
    };
    (static setter $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::STATIC,
            kind: $crate::NativeMemberKind::Property {
                get: None,
                set: Some($func),
            },
        }
    };
    (getter $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::NONE,
            kind: $crate::NativeMemberKind::Property {
                get: Some($func),
                set: None,
            },
        }
    };
    (setter $name:literal => $func:expr) => {
        $crate::NativeMemberDef {
            name: $name,
            flags: $crate::MemberFlags::NONE,
            kind: $crate::NativeMemberKind::Property {
                get: None,
                set: Some($func),
            },
        }
    };
}

/// Declare a static [`NativeClassDef`].
///
/// ```ignore
/// #[derive(Default)]
/// struct RectState { w: i64, h: i64 }
///
/// native_class! {
///     class Rect: RECT_CLASS {
///         name: "Rect";
///         state: RectState;
///         construct: rect_construct;
///         members: {
///             (method "area" => rect_area),
///             (getter "width" => rect_get_width),
///             (setter "width" => rect_set_width),
///         }
///     }
/// }
/// ```
///
/// The state type must implement `Default`. Getter/setter entries with the
/// same property name are merged into one accessor slot at registration.
#[macro_export]
macro_rules! native_class {
    (
        class $cls:ident : $def:ident {
            name: $name:literal;
            state: $state:ty;
            $(construct: $ctor:expr;)?
            $(finalize: $fin:expr;)?
            $(ops: $ops:expr;)?
            members: { $($members:tt),* $(,)? }
        }
    ) => {
        pub static $def: $crate::NativeClassDef = $crate::NativeClassDef {
            name: $name,
            base: None,
            make_state: Some($crate::native::default_state::<$state> as fn() -> Box<dyn $crate::NativeState>),
            construct: {
                let c: Option<$crate::NativeMethodFn> = None;
                let _ = &c;
                $(let c = Some($ctor as $crate::NativeMethodFn);)?
                c
            },
            finalize: {
                let f: Option<fn(&mut $crate::Vm, $crate::ObjId)> = None;
                let _ = &f;
                $(let f = Some($fin as fn(&mut $crate::Vm, $crate::ObjId));)?
                f
            },
            ops: {
                let o: &'static $crate::ClassOps = &$crate::ClassOps::EMPTY;
                let _ = &o;
                $(let o = $ops;)?
                o
            },
            members: &[ $($crate::__tjs_native_member! $members),* ],
        };
        #[allow(dead_code)]
        const _: fn() = || {
            let _ = stringify!($cls);
        };
    };
}
