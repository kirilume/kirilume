//! Native class machinery tests: `NativeClassDef` + `native_class!` macro,
//! typed instance state (`NativeStore`), getter/setter properties and method
//! dispatch through the meta/super resolution chain.

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

#[derive(Default)]
struct RectState {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl tjs2::NativeState for RectState {}

fn rect_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<RectState>(this)?;
    if args.len() >= 4 {
        st.x = tjs2::ops::to_integer(&args[0]);
        st.y = tjs2::ops::to_integer(&args[1]);
        st.w = tjs2::ops::to_integer(&args[2]);
        st.h = tjs2::ops::to_integer(&args[3]);
    }
    Ok(Value::Void)
}

fn rect_area(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<RectState>(this)?;
    Ok(Value::Integer(st.w * st.h))
}

fn rect_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let k = args.first().map(tjs2::ops::to_integer).unwrap_or(1);
    let st = vm.native_state_mut::<RectState>(this)?;
    st.w *= k;
    st.h *= k;
    Ok(Value::Integer(st.w * st.h))
}

fn rect_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RectState>(this)?.w))
}

fn rect_set_width(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<RectState>(this)?.w = tjs2::ops::to_integer(&v);
    Ok(())
}

fn rect_create(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    // Static helper: returns a fresh Rect through the class is not wired for
    // constructors yet, so just echo the first arg (exercises static dispatch).
    Ok(args.first().cloned().unwrap_or(Value::Void))
}

native_class! {
    class Rect: RECT_CLASS {
        name: "Rect";
        state: RectState;
        construct: rect_construct;
        members: {
            (method "area" => rect_area),
            (method "scale" => rect_scale),
            (getter "width" => rect_get_width),
            (setter "width" => rect_set_width),
            (static method "echo" => rect_create),
        }
    }
}

fn eval_with_rect(src: &str) -> Value {
    let src = &format!("var res;\n{}", src);
    let program = tjs2::compile(src).expect("compile");
    let mut vm = Vm::new(program);
    vm.register_native_class(&RECT_CLASS).expect("register");
    vm.run().expect("run");
    vm.get_global("res")
}

#[test]
fn native_class_ctor_methods_and_property() {
    let v = eval_with_rect(
        "var r = new Rect(3, 4, 5, 6);\nres = r.area() + \":\" + r.width;",
    );
    match v {
        Value::String(s) => assert_eq!(s.as_ref(), "30:5"),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn native_property_setter_and_method_mutation() {
    let v = eval_with_rect(
        "var r = new Rect(0, 0, 2, 3);\nr.width = 10;\nvar a = r.area();\nvar b = r.scale(2);\nres = a * 1000 + b;",
    );
    match v {
        Value::Integer(i) => assert_eq!(i, 30 * 1000 + 20 * 6),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn native_class_is_reachable_as_global_and_static_member() {
    let v = eval_with_rect("res = Rect.echo(7);");
    match v {
        Value::Integer(i) => assert_eq!(i, 7),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn native_state_is_per_instance() {
    let v = eval_with_rect(
        "var a = new Rect(0, 0, 2, 3);\nvar b = new Rect(0, 0, 5, 6);\na.width = 4;\nres = a.area() * 100 + b.area();",
    );
    match v {
        Value::Integer(i) => assert_eq!(i, 4 * 3 * 100 + 30),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn method_receives_receiver_as_this_and_this_proxy_falls_back_to_global() {
    // Inside a class method, an unresolved identifier is looked up on the
    // instance first, then on the global object (TJS2 `this-proxy`).
    let program = tjs2::compile(
        "class A { var v = 1; function f() { return v + Math.floor(7 / 2); } }\nvar res;\nres = (new A()).f();",
    )
    .unwrap();
    let mut vm = Vm::new(program);
    vm.run().unwrap();
    match vm.get_global("res") {
        Value::Real(r) => assert_eq!(r, 4.0),
        Value::Integer(i) => assert_eq!(i, 4),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn native_function_value_can_be_detached_and_called() {
    let v = eval_with_rect("var r = new Rect(0, 0, 3, 7); var f = r.area; res = f();");
    match v {
        Value::Integer(i) => assert_eq!(i, 21),
        other => panic!("unexpected {:?}", other),
    }
}


#[derive(Default)]
struct OutProbeState;

impl tjs2::NativeState for OutProbeState {}

fn outprobe_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn outprobe_fill(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let _ = vm.native_state::<OutProbeState>(this)?;
    vm.set_out_param(0, Value::Real(1.5));
    vm.set_out_param(1, Value::Integer(7));
    vm.set_out_param(2, Value::Real(2.0));
    Ok(Value::Integer(1))
}

native_class! {
    class OutProbe: OUT_PROBE_CLASS {
        name: "OutProbe";
        state: OutProbeState;
        construct: outprobe_construct;
        members: {
            (method "fill" => outprobe_fill),
        }
    }
}

fn discard_probe(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let discarded = vm.native_result_discarded();
    vm.put_global("lastDiscarded", Value::Integer(if discarded { 1 } else { 0 }));
    Ok(Value::Integer(if discarded { 1 } else { 0 }))
}

native_class! {
    class DiscardProbe: DISCARD_PROBE_CLASS {
        name: "DiscardProbe";
        state: ();
        members: {
            (static method "ping" => discard_probe),
        }
    }
}

#[test]
fn native_method_observes_discarded_call_result() {
    let src = "var res;\nDiscardProbe.ping();\nvar a = lastDiscarded;\n\
        var x = DiscardProbe.ping();\nvar b = lastDiscarded;\n\
        res = a * 100 + b * 10 + x;";
    let program = tjs2::compile(src).expect("compile");
    let mut vm = Vm::new(program);
    vm.register_native_class(&DISCARD_PROBE_CLASS).expect("register");
    vm.run().expect("run");
    match vm.get_global("res") {
        Value::Integer(i) => assert_eq!(i, 100),
        other => panic!("expected integer, got {:?}", other),
    }
}

#[test]
fn native_out_params_write_back_to_local_variables() {
    let src = "var res;\nvar p = new OutProbe();\n\
        function testLocal(){\n\
            var a = 111, b = 222, c = 333;\n\
            var r = p.fill(a, b, c);\n\
            return r + \":\" + a + \":\" + b + \":\" + c;\n\
        }\n\
        function testStored(){\n\
            var a = 1, b = 2, c = 3;\n\
            var f = p.fill;\n\
            var r = f(a, b, c);\n\
            return r + \":\" + a + \":\" + b + \":\" + c;\n\
        }\n\
        var ga = 10, gb = 20, gc = 30;\n\
        var prop = %[a: 10, b: 20, c: 30];\n\
        var r1 = testLocal();\n\
        var r2 = testStored();\n\
        var r3 = p.fill(ga, gb, gc);\n\
        var r4 = p.fill(prop.a, prop.b, prop.c);\n\
        res = r1 + \"|\" + r2 + \"|\" + r3 + \":\" + ga + \":\" + gb + \":\" + gc + \"|\" + r4 + \":\" + prop.a + \":\" + prop.b + \":\" + prop.c;";
    let program = tjs2::compile(src).expect("compile");
    let mut vm = Vm::new(program);
    vm.register_native_class(&OUT_PROBE_CLASS).expect("register");
    vm.run().expect("run");
    match vm.get_global("res") {
        Value::String(s) => assert_eq!(s.as_ref(), "1:1.5:7:2|1:1.5:7:2|1:10:20:30|1:10:20:30"),
        other => panic!("expected string, got {:?}", other),
    }
}
