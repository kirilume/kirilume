//! Built-in globals and core native classes installed into every new VM.
//!
//! Core language classes (`Array`, `Dictionary`, `Date`, `Math`, `Exception`,
//! `RegExp`) are registered exactly like the original TJS2 engine registers
//! `tTJSArrayClass`, `tTJSDictionaryClass`, `tTJSNC_Date`, `tTJSNC_Math`,
//! `tTJSNC_Exception` and `tTJSNC_RegExp`: as native classes backed by
//! `NativeClassDef` + `NativeStore`. Only host convenience functions (`print`,
//! `console`, `String`) are plain native functions.

use crate::error::TjsThrow;
use crate::object::ScriptObject;
use crate::ops;
use crate::value::Value;
use crate::vm::Vm;

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Void)
}

pub(crate) fn install(vm: &mut Vm) {
    // ---- global functions ----
    let f = vm.make_native_fn(b_print);
    vm.put_global("print", f);
    let f = vm.make_native_fn(b_string);
    vm.put_global("String", f);
    vm.put_global("NaN", Value::Real(f64::NAN));
    vm.put_global("Infinity", Value::Real(f64::INFINITY));

    // ---- console ----
    let console = vm.alloc_obj(ScriptObject::plain());
    let log = vm.make_native_fn(b_print);
    vm.put_prop(console, "log", log);
    let warn = vm.make_native_fn(b_print);
    vm.put_prop(console, "warn", warn);
    let error = vm.make_native_fn(b_print);
    vm.put_prop(console, "error", error);
    vm.put_global("console", Value::Object(console));

    // ---- core native classes ----
    let classes = [
        &crate::array::ARRAY_CLASS,
        &crate::dictionary::DICTIONARY_CLASS,
        &crate::date::DATE_CLASS,
        &crate::math::MATH_CLASS,
        &crate::exception::EXCEPTION_CLASS,
        &crate::regexp::REGEXP_CLASS,
    ];
    for def in classes {
        vm.register_native_class(def)
            .unwrap_or_else(|e| panic!("register built-in class {}: {}", def.name, e));
    }

    // Math.RandomGenerator (nested class, not a global).
    if let Some(math_id) = vm.native_classes.get("Math").copied() {
        let rg = vm
            .ensure_native_class(&crate::math::RANDOM_GENERATOR_CLASS)
            .expect("register RandomGenerator native class");
        vm.put_prop(math_id, "RandomGenerator", Value::Object(rg));
    }
}

fn b_print(_vm: &mut Vm, _this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = args
        .iter()
        .map(ops::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    println!("{}", text);
    Ok(Value::Void)
}

fn b_string(_vm: &mut Vm, _this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        Ok(Value::string(""))
    } else {
        Ok(Value::string(ops::to_string(&arg(args, 0))))
    }
}
