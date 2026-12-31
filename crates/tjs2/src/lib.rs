//! `tjs2` — zero-dependency TJS2 script engine (value model, object arena,
//! compiler and bytecode VM).
//!
//! This crate is one of the crates of the krkr reimplementation. It is kept
//! free of external dependencies on purpose: TJS2 is a self-contained script
//! runtime, and the decoding / rendering libraries belong to the other krkr
//! crates.
//!
//! Design highlights:
//! * `Value` is an `enum`, replacing the C++ `tTJSVariant` union.
//! * Objects live in a generational arena and are referenced by `ObjId`
//!   (index + generation) instead of raw `iTJSDispatch2*` pointers.
//! * `ScriptObject { meta, props, data }`: member lookup and inheritance are a
//!   single VM-level resolution algorithm (`meta` -> class object ->
//!   `super_class`), not a closed `ObjectKind` enum; `ObjectData` only carries
//!   internal slots (array/closure/class/native).
//! * Native classes are static `NativeClassDef` tables with Rust fn pointers
//!   (`native.rs`, `native_class!`); per-instance state is a `NativeState`
//!   trait object in a typed `NativeStore` (GC is a direct trait call).
//! * Script exceptions are `Result<_, TjsThrow>`; the VM unwinds its own
//!   try-handler stack instead of throwing C++ exceptions.
//! * Locals are statically allocated frame slots (`Frame.locals`); a function
//!   value only binds `this` (`ObjThis`), matching TJS2's closure model.

mod classes;
mod clock;
mod core;
mod frontend;

pub use classes::builtins;
#[cfg(target_arch = "wasm32")]
pub use clock::set_clock_ms;
use classes::{array, date, dictionary, exception, math, regex, regexp};
pub use core::{arena, bytecode, error, native, object, ops, value};
use core::{binserde, format, fxhash, octpack};
pub use frontend::{ast, compiler, lexer, parser, preprocess};
pub mod legacy;
pub mod vm;

pub use arena::{Arena, ObjId};
pub use bytecode::{
    Argc, BinOp, CallArgKind, CallSpec, ClassTemplate, FunctionProto, Instr, Op, Program, PropDef,
    RegCode, RegOp, TryHandler, UnOp,
};
pub use compiler::{compile, compile_expression};
pub use error::{CompileError, TjsThrow};
pub use native::{
    ClassOps, ClassRegistry, MemberFlags, NativeClassDef, NativeComponent, NativeGetterFn,
    NativeMemberDef, NativeMemberKind, NativeMethodFn, NativeSetterFn, NativeState, NativeStore,
};
pub use object::{
    ClassData, FunctionCode, FunctionObject, ObjectData, PropSlot, ScriptObject,
};
pub use value::Value;
pub use vm::{ClassMemberAttach, StorageHooks, Vm, VmIo};

/// Compile and run `source`, returning the script's completion value.
pub fn run(source: &str) -> Result<Value, String> {
    let program = compile(source).map_err(|e| e.to_string())?;
    let mut vm = Vm::new(program);
    vm.run().map_err(|e| e.message())
}

/// Build an `Array` native instance from host/native code.
pub fn new_array(vm: &mut Vm, items: Vec<Value>) -> Value {
    Value::Object(crate::array::new_array_object(vm, items))
}

/// Build an empty `Dictionary` native instance from host/native code.
pub use dictionary::assign_struct;

/// Wrap a thrown native error into an `Exception` value for script handlers.
pub fn exception_value(vm: &mut Vm, err: TjsThrow) -> Value {
    exception::exception_object_value(vm, err)
}

pub fn new_dictionary(vm: &mut Vm) -> Value {
    Value::Object(crate::dictionary::new_dictionary_object(vm))
}

/// True when `bytes` starts with the `KBAD100\0` binary serialization header.
pub fn is_binary_serialized(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && &bytes[..8] == b"KBAD100\0"
}

/// Load a standalone `KBAD100\0` binary-serialized variant (reference
/// `tTJS::LoadByteCode` binary branch, used by `Scripts.evalStorage`).
pub fn load_binary_value(vm: &mut Vm, bytes: &[u8]) -> Result<Value, TjsThrow> {
    crate::binserde::load_binary(vm, bytes, crate::binserde::LoadTarget::None)
}

/// Build an `Exception` instance value (for engine-thrown script errors).
pub fn new_exception(vm: &mut Vm, message: &str, trace: &str) -> Value {
    Value::Object(crate::exception::new_exception_object(vm, message, trace))
}

/// Like [`run`], but keeps the thrown script value intact.
pub fn run_value(source: &str) -> Result<Value, TjsThrow> {
    let program = compile(source).map_err(|e| TjsThrow::error(e.to_string()))?;
    let mut vm = Vm::new(program);
    vm.run()
}
