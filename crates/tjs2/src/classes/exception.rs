//! Native `Exception` class, mirroring the original TJS2 `tjsException.cpp`.
//!
//! The constructor only populates the `message` and `trace` members on the
//! freshly created instance.

use crate::native_class;
use crate::{ObjId, TjsThrow, Value, Vm};

#[derive(Default)]
pub(crate) struct ExceptionState;

impl crate::NativeState for ExceptionState {}

fn exception_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let message = args.first().cloned().unwrap_or_else(|| Value::string(""));
    let trace = args.get(1).cloned().unwrap_or_else(|| Value::string(""));
    vm.put_prop(this, "message", message);
    vm.put_prop(this, "trace", trace);
    Ok(Value::Void)
}

native_class! {
    class Exception: EXCEPTION_CLASS {
        name: "Exception";
        state: ExceptionState;
        construct: exception_construct;
        members: {
            (method "finalize" => crate::native::empty_finalize),
        }
    }
}

/// Build an `Exception` instance from host/native code.
pub(crate) fn new_exception_object(vm: &mut Vm, message: &str, trace: &str) -> ObjId {
    match vm.new_native_instance(&EXCEPTION_CLASS, Box::new(ExceptionState)) {
        Ok(id) => {
            vm.put_prop(id, "message", Value::string(message));
            vm.put_prop(id, "trace", Value::string(trace));
            id
        }
        Err(_) => {
            let id = vm.alloc_obj(crate::object::ScriptObject::plain());
            vm.put_prop(id, "message", Value::string(message));
            vm.put_prop(id, "trace", Value::string(trace));
            id
        }
    }
}

/// Convert a thrown value into the payload exposed to script catch blocks /
/// `System.exceptionHandler`: native errors become `Exception` instances
/// (with `message` and `trace`), explicit values and objects pass through.
pub fn exception_object_value(vm: &mut Vm, err: TjsThrow) -> Value {
    if err.is_explicit() || matches!(err.value(), Value::Object(_)) {
        err.into_value()
    } else {
        let msg = err.message();
        let trace = err.trace_string();
        Value::Object(new_exception_object(vm, &msg, &trace))
    }
}
