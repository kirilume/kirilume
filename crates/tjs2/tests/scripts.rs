//! End-to-end script tests for the TJS2 engine.
//!
//! Each test compiles a real script, runs it, and inspects the global `res`
//! assigned by the script.

use tjs2::{compile, Value, Vm};

fn eval(src: &str) -> Value {
    let src = &format!("var res;\n{}", src);
    let program = compile(src).unwrap_or_else(|e| panic!("compile failed: {}\nscript:\n{}", e, src));
    let mut vm = Vm::new(program);
    vm.run()
        .unwrap_or_else(|e| panic!("run failed: {}\nscript:\n{}", e, src));
    vm.get_global("res")
}

#[test]
fn class_member_property_object_is_rebound_to_instance() {
    // Reference RegisterObjectMember copies class members into each new
    // instance and unconditionally rebinds object values' ObjThis to the
    // instance. A top-level `property` assigned with `&Class.member = &Prop`
    // must run its getter with the instance as `this` (FHA/KISS pattern:
    // `&SystemActionBase.qsaveBookmarkNumber = &PropQSaveBookmarkNumber`
    // whose getter reads `kag`).
    let src = "property GlobalProp { getter { return kag.v; } }\n\
        class Base {\n\
            var _kag;\n\
            property kag { getter { return _kag; } }\n\
            function Base(w) { _kag = w; }\n\
        }\n\
        &Base.q = &GlobalProp;\n\
        var b = new Base(%[v: 42]);\n\
        res = b.q;";
    assert_eq!(eval_int(src), 42);
}

#[test]
fn top_level_nested_function_declarations_are_global() {
    // Reference tTJSInterCodeContext::Commit puts every function declared
    // under ctTopLevel (even inside blocks / untaken branches) into the
    // script prologue as a member of `this` (Fate/hollow ataraxia's
    // disposerplugin.tjs defines teardownGarbage inside an if block).
    let src = "if (true) { function nestedA() { return 3; } }\n\
        if (false) { function nestedB() { return 4; } }\n\
        res = nestedA() + nestedB();";
    assert_eq!(eval_int(src), 7);
}

#[test]
fn preprocessor_identifiers_allow_non_ascii_letters() {
    // Reference `TJS_iswalpha` accepts Unicode letters, so Japanese
    // preprocessor variable names (used by Fate/hollow ataraxia's init.tjs)
    // are valid.
    let src = "@set(記録を見る時に記録されていない所は見ないようにする = 1)\n\
        @if(記録を見る時に記録されていない所は見ないようにする==1)\n\
        res = 7;\n@endif\n";
    assert_eq!(eval_int(src), 7);
}

#[test]
fn expression_mode_without_result_accepts_statements() {
    // Reference `Scripts.eval` with a discarded result still compiles in
    // expression mode (trailing ';') but does not prepend `return`, so
    // function/var declarations are valid. Requesting a result wraps the
    // source in `return`, where `function name {}` is not an expression.
    let src = "function checkRegistedKey { return 'useful'; } function checkDisc { return 'useful'; }";
    assert!(tjs2::compiler::compile_expression(src, false).is_ok());
    assert!(tjs2::compiler::compile_expression(src, true).is_err());
    let program = tjs2::compiler::compile_expression("var x = 4;", false).expect("compile");
    let mut vm = Vm::new(program);
    vm.run().expect("run");
    match vm.get_global("x") {
        Value::Integer(4) => {}
        other => panic!("expected 4, got {:?}", other),
    }
}

fn eval_int(src: &str) -> i64 {
    match eval(src) {
        Value::Integer(i) => i,
        other => panic!("expected integer, got {:?}", other),
    }
}

fn eval_str(src: &str) -> String {
    match eval(src) {
        Value::String(s) => s.to_string(),
        other => panic!("expected string, got {:?}", other),
    }
}

#[test]
fn arithmetic_and_precedence() {
    assert_eq!(eval_int("res = 1 + 2 * 3;"), 7);
    assert_eq!(eval_int("res = (1 + 2) * 3;"), 9);
    assert_eq!(eval_int("res = 10 - 4 - 3;"), 3);
    assert_eq!(eval_int("res = 2 * 3 + 4 * 5;"), 26);
    assert_eq!(eval_int("res = 17 % 5;"), 2);
    assert_eq!(eval_int("res = 1 << 4;"), 16);
    assert_eq!(eval_int("res = 255 >> 4;"), 15);
    assert_eq!(eval_int("res = 6 & 3;"), 2);
    assert_eq!(eval_int("res = 6 | 1;"), 7);
    assert_eq!(eval_int("res = 6 ^ 3;"), 5);
    assert_eq!(eval_int("res = ~0;"), -1);
}

#[test]
fn decimal_integer_literal_wraps_on_overflow() {
    // Reference `TJSParseDecimalInteger` accumulates digits in a signed
    // 64-bit integer, so literals past i64::MAX wrap modulo 2^64.
    assert_eq!(eval_int("res = 9223372036854775808;"), i64::MIN);
    assert_eq!(eval_int("res = 9223372036854775809;"), i64::MIN + 1);
    assert_eq!(eval_int("res = 18446744073709551615;"), -1);
    assert_eq!(eval_int("res = -9223372036854775808;"), i64::MIN);
    assert_eq!(
        eval_int("res = -9223372036854775808 | 117 << 24 | 117;"),
        i64::MIN | (117i64 << 24) | 117
    );
}

#[test]
fn real_division_and_integer_division() {
    assert!(matches!(eval("res = 5 / 2;"), Value::Real(r) if r == 2.5));
    assert_eq!(eval_int("res = 5 \\ 2;"), 2);
    assert_eq!(eval_int("res = 7 \\ 2;"), 3);
    assert_eq!(eval_int("res = -7 \\ 2;"), -4);
    assert!(matches!(eval("res = 1.5 + 1;"), Value::Real(r) if r == 2.5));
}

#[test]
fn strings_and_coercion() {
    assert_eq!(eval_str("res = \"a\" + 1 + 2;"), "a12");
    assert_eq!(eval_str("res = 1 + 2 + \"a\";"), "3a");
    assert_eq!(eval_str("res = \"x\\ny\\t\\\"z\\\"\";"), "x\ny\t\"z\"");
    assert_eq!(eval_str("res = \"hello\".toUpperCase();"), "HELLO");
    assert_eq!(eval_str("res = \"ABC\".toLowerCase();"), "abc");
    // Reference TJS2 folds ASCII only; full-width Latin letters stay unchanged.
    assert_eq!(eval_str("res = \"ソフィーティアＡ\".toLowerCase();"), "ソフィーティアＡ");
    assert_eq!(eval_str("res = \"ソフィーティアａ\".toUpperCase();"), "ソフィーティアａ");
    assert_eq!(eval_str("res = \"abc\".substring(1, 3);"), "bc");
    assert_eq!(eval_str("res = \"abcdef\".substr(2, 3);"), "cde");
    assert_eq!(eval_int("res = \"hello\".length;"), 5);
    assert_eq!(eval_int("res = \"hello\".indexOf(\"ll\");"), 2);
    assert_eq!(eval_int("res = \"hello\".indexOf(\"zz\");"), -1);
    assert_eq!(eval_str("res = \"hello\".charAt(1);"), "e");
    assert_eq!(eval_int("res = \"a,b,c\".split(\",\").length;"), 3);
    assert_eq!(eval_str("res = \"  hi  \".trim();"), "hi");
    assert_eq!(eval_str("res = \"aaa\".replace(\"a\", \"b\");"), "baa");
    assert_eq!(eval_str("res = \"ab\" + \"cd\".slice(1);"), "abd");
    assert_eq!(eval_int("res = \"x\".repeat(5).length;"), 5);
}

#[test]
fn comparisons_and_logic() {
    assert_eq!(eval_int("res = 3 > 2;"), 1);
    assert_eq!(eval_int("res = 3 < 2;"), 0);
    assert_eq!(eval_int("res = 2 <= 2;"), 1);
    assert_eq!(eval_int("res = 1 == \"1\";"), 1);
    assert_eq!(eval_int("res = 1 === \"1\";"), 0);
    assert_eq!(eval_int("res = 1 === 1;"), 1);
    assert_eq!(eval_int("res = 1 != 2;"), 1);
    assert_eq!(eval_int("res = 1 !== 1;"), 0);
    assert_eq!(eval_int("res = \"a\" < \"b\";"), 1);
    assert_eq!(eval_int("res = !0;"), 1);
    assert_eq!(eval_int("res = !\"\";"), 1);
    // Reference TJS: strings convert via AsInteger() for boolean contexts.
    assert_eq!(eval_int("res = !\"x\";"), 1);
    assert_eq!(eval_int("res = !!\"x\";"), 0);
    assert_eq!(eval_int("res = !!\"1\";"), 1);
    assert_eq!(eval_int("res = !!\"true\";"), 1);
    assert_eq!(eval_int("res = !!\"false\";"), 0);
    // TJS2 logical operators always yield an Integer 0/1 (condition flag), not
    // the operand value as in JavaScript.
    assert_eq!(eval_int("res = (3 > 2 && 0) || 5;"), 1);
    assert_eq!(eval_int("res = (3 > 2 && 7) || 5;"), 1);
    assert_eq!(eval_int("res = 2 || 3;"), 1);
    assert_eq!(eval_int("res = 2 && 3;"), 1);
    assert_eq!(eval_int("res = 0 || 7;"), 1);
    assert_eq!(eval_int("res = 0 && 7;"), 0);
    assert_eq!(eval_int("res = void || void;"), 0);
    assert_eq!(eval_int("res = void && 1;"), 0);
    assert_eq!(eval_str("res = 0 && side_effect(); res = \"short\";"), "short");
    assert_eq!(eval_str("res = (1 ? \"y\" : \"n\");"), "y");
}

#[test]
fn typeof_and_conversions() {
    assert_eq!(
        eval_str(
            "res = typeof 1 + \",\" + typeof 1.5 + \",\" + typeof \"x\" + \",\" + typeof void + \",\" + typeof [];"
        ),
        "Integer,Real,String,void,Object"
    );
    // Missing object members yield "undefined" (original VM_TYPEOFD/I) and a
    // local holding void yields "void"; bare missing globals fail like the
    // reference VM.
    assert_eq!(
        eval_str(
            "function f() { var v; return typeof v + \":\" + typeof global.missing; }\n\
             res = (function(){ try { return typeof missing_global; } catch (e) { return \"ERR\"; } })() + \":\" + typeof global.not_there + \":\" + f();"
        ),
        "ERR:undefined:void:undefined"
    );
    assert_eq!(eval_int("res = int(\"42\") + int(\"0x10\");"), 58);
    assert_eq!(eval_int("res = int(3.9);"), 3);
    assert!(matches!(eval("res = real(\"2.5\");"), Value::Real(r) if r == 2.5));
    assert_eq!(eval_str("res = String(123);"), "123");
    // Built-in Array/Dictionary have no `finalize` member (scripts use
    // `dict["finalize"] === void` as a key-presence check).
    assert_eq!(
        eval_str(
            "var d = new Dictionary(); var a = []; res = typeof d[\"finalize\"] + \":\" + (d[\"finalize\"] === void) + \":\" + (a[\"finalize\"] === void);"
        ),
        "undefined:1:1"
    );
}

#[test]
fn functions_and_recursion() {
    assert_eq!(
        eval_int(
            "function fib(n) { if (n < 2) return n; return fib(n - 1) + fib(n - 2); }\nres = fib(10);"
        ),
        55
    );
    // Function declarations are hoisted.
    assert_eq!(
        eval_int("res = twice(21); function twice(x) { return x * 2; }"),
        42
    );
    // Extra / missing args.
    assert_eq!(
        eval_int("function add(a, b) { return a + b; } res = add(1, 2, 3);"),
        3
    );
    assert!(matches!(
        eval("function f(a, b) { return a + b; } res = f(1);"),
        Value::Real(x) if x == 1.0
    ));
    // `this` inside a plain call falls back to captured this (global).
    assert_eq!(
        eval_int("function set() { this.x = 9; return 0; } set(); res = global.x;"),
        9
    );
}

#[test]
fn ellipsis_forwards_caller_arguments() {
    // All incoming arguments are forwarded, including extras beyond the
    // relay's declared parameters.
    assert_eq!(
        eval_int(
            "function target(a, b, c) { return a * 100 + b * 10 + c; }\n\
             function relay(x) { return target(...); }\n\
             res = relay(1, 2, 3);"
        ),
        123
    );
    // Forwarding passes the current frame's exact argument count.
    assert_eq!(
        eval_int(
            "function count(a, b) { return (a === void ? 0 : 1) * 10 + (b === void ? 0 : 1); }\n\
             function relay() { return count(...); }\n\
             res = (relay() === 0) + (relay(7) === 10) + (relay(7, 8) === 11);"
        ),
        3
    );
    // Method calls forward too.
    assert_eq!(
        eval_str(
            "var o = %[ prefix: \"<\", wrap: function(a, b) { return this.prefix + a + b + \">\"; } ];\n\
             function relay(a, b) { return o.wrap(...); }\n\
             res = relay(\"A\", \"B\");"
        ),
        "<AB>"
    );
    // Native methods receive forwarded arguments.
    assert_eq!(
        eval_str("function joinAll(a) { return [1, 2, 3].join(...); } res = joinAll(\"-\");"),
        "1-2-3"
    );
    // Chained forwarding across frames that declare no parameters.
    assert_eq!(
        eval_str(
            "function leaf(a, b) { return a + \":\" + b; }\n\
             function middle() { return leaf(...); }\n\
             function top(a, b) { return middle(...); }\n\
             res = top(\"x\", \"y\");"
        ),
        "x:y"
    );
    // `...` inside a nested function forwards that function's own arguments,
    // not the enclosing function's.
    assert_eq!(
        eval_str(
            "function collect(a, b) { return a + \":\" + b; }\n\
             function outer(x, y) {\n\
               function inner(q) { return collect(...); }\n\
               return inner(\"in1\", \"in2\");\n\
             }\n\
             res = outer(\"out1\", \"out2\");"
        ),
        "in1:in2"
    );
}

#[test]
fn ellipsis_forwards_to_super_methods_constructors_and_new() {
    assert_eq!(
        eval_int(
            "class Base {\n\
               var ctor = 0;\n\
               function Base(a, b) { this.ctor = a * 10 + b; }\n\
               function calc(x, y, z) { return x * 100 + y * 10 + z; }\n\
             }\n\
             class Sub extends Base {\n\
               function Sub(a, b) { super.Base(...); }\n\
               function calc(x) { return super.calc(...); }\n\
             }\n\
             var s = new Sub(1, 2);\n\
             res = s.ctor * 1000 + s.calc(3, 4, 5);"
        ),
        12345
    );
    // `this` method calls inside a class forward all received arguments.
    assert_eq!(
        eval_int(
            "class L {\n\
               function onExecute(a, b) { return a + b; }\n\
               function onMouseUp(x, y) { return this.onExecute(...); }\n\
             }\n\
             res = (new L()).onMouseUp(20, 22);"
        ),
        42
    );
    // `new C(...)` forwards the current frame's arguments to the constructor.
    assert_eq!(
        eval_int(
            "class P { var v = 0; function P(a, b) { this.v = a * 10 + b; } }\n\
             function make(a, b) { return new P(...); }\n\
             res = make(4, 2).v;"
        ),
        42
    );
}

#[test]
fn ellipsis_requires_a_function_context_and_sole_argument() {
    assert!(compile("function f() { g(1, ...); }").is_err());
    assert!(compile("function f() { g(..., 1); }").is_err());
    assert!(compile("function f() { var x = ...; }").is_err());
    let e = compile("g(...);").unwrap_err();
    assert!(e.to_string().contains("out of functions"), "error: {}", e);
    assert!(compile("var x = 1; g(...);").is_err());
    assert!(compile("function f() { g(...); }").is_ok());
    assert!(compile("class C { function m() { this.g(...); } }").is_ok());
}

#[test]
fn null_is_distinct_from_void() {
    // `null` is an object variant with a null pointer: typeof is "Object",
    // its string cast is the stable null-object debug string (used by KAG's
    // UI loader as a state key), and it never compares equal to void/0/"".
    assert_eq!(
        eval_str("res = typeof null + \":\" + typeof (string)null + \":\" + (string)null;"),
        "Object:String:(object 0000000000000000:0000000000000000)"
    );
    assert_eq!(
        eval_int(
            "res = (!null) + (null === null) + (null == null) + (null == void) + (null === void) + (null == 0) + (null == \"\");"
        ),
        3
    );
    assert_eq!(
        eval_int(
            "function f(x = 5) { return (x === null) ? 7 : ((x === 5) ? 8 : 9); }\n\
             res = f() * 10 + f(null);"
        ),
        87
    );
    assert_eq!(
        eval_int("var d = %[]; var k = (string)null; d[k] = 3; res = d[k];"),
        3
    );
}

#[test]
fn tjs_closures_bind_this_not_lexical_locals() {
    // TJS2 resolves identifiers that are not local to the function against
    // `this`; an inner function does NOT capture outer function locals.
    // Reading an outer local's name from an inner function looks it up on
    // `this`/global and fails when absent.
    assert_eq!(
        eval_str("function outer() { var n = 5; function inner() { return n; } try { return inner(); } catch (e) { return e.message; } } res = outer();"),
        "Member \"n\" does not exist"
    );
    // Writing an outer local's name from an inner function fails and leaves
    // the outer local untouched.
    assert_eq!(
        eval_int("function outer() { var n = 5; function inner() { try { n = 9; } catch (e) {} } inner(); return n; } res = outer();"),
        5
    );
    // State shared through `this` behaves as a bound-this closure.
    assert_eq!(
        eval_int(
            "function make() { this.c = 0; this.next = function () { this.c = this.c + 1; return this.c; }; }\nmake();\nres = global.next() + global.next();"
        ),
        3
    );
    // A method value closes over its receiver when called as a member.
    assert_eq!(
        eval_int("var o = %[n: 7, get: function () { return this.n; }];\nres = o.get();"),
        7
    );
    // Calling the same function through another object rebinds `this`.
    assert_eq!(
        eval_int(
            "var o = %[n: 7, get: function () { return this.n; }]; var p = %[n: 40, get: o.get]; res = p.get();"
        ),
        40
    );
}

#[test]
fn frame_locals_are_per_call() {
    assert_eq!(
        eval_int("function f(n) { var s = n * 2; return s; } res = f(3) + f(4);"),
        14
    );
    // TJS2 `var` bindings are block-scoped (reference EnterBlock /
    // Namespace.Push): an inner `var` shadows the outer binding and does not
    // hoist into the enclosing function scope.
    assert_eq!(
        eval_int("function f() { var x = 5; { var x = 2; } return x; } res = f();"),
        5
    );
    // Reusing the same `var i` name in nested loops creates shadowing block
    // scopes instead of corrupting the outer loop counter.
    assert_eq!(
        eval_int(
            "function f() { var n = 0; for (var i = 0; i < 3; i++) { for (var i = 0; i < 2; i++) { n++; } } return n; } res = f();"
        ),
        6
    );
}

#[test]
fn arrays_objects_and_methods() {
    assert_eq!(
        eval_str("var a = [1, 2, 3]; a.push(4); res = a.length + \":\" + a.join(\"-\");"),
        "4:1-2-3-4"
    );
    assert_eq!(
        eval_int("var a = [1, 2, 3]; res = a.pop() + a.shift() + a.length;"),
        3 + 1 + 1
    );
    assert_eq!(
        eval_int("var a = [10, 20, 30]; res = a.indexOf(20);"),
        1
    );
    assert_eq!(
        eval_str("var a = [1, 2, 3, 4]; res = a.slice(1, 3).join(\",\");"),
        "2,3"
    );
    assert_eq!(
        eval_int("var a = [1, 2]; a[4] = 9; res = a.length;"),
        5
    );
    assert_eq!(
        eval_int("var o = %[a: 1, \"b\": 2]; o.c = o.a + o.b; res = o.c;"),
        3
    );
    assert_eq!(
        eval_int("var o = %[a: 1]; res = o.missing === void;"),
        1
    );
    assert_eq!(eval_int("res = (%[a: 1]).a;"), 1);
    assert_eq!(eval_int("res = [1,2,3][1];"), 2);
}

#[test]
fn loops_and_control_flow() {
    assert_eq!(
        eval_int("var s = 0; for (var i = 0; i < 5; i++) s += i; res = s;"),
        10
    );
    assert_eq!(
        eval_int(
            "var s = 0, i = 0; while (i < 10) { i++; if (i % 2 == 0) continue; if (i > 7) break; s += i; } res = s;"
        ),
        16
    );
    assert_eq!(
        eval_int("var i = 0, s = 0; do { s += i; i++; } while (i < 4); res = s;"),
        6
    );
    assert_eq!(
        eval_int("var i = 0, s = 0; for (;;) { if (i >= 3) break; s += i; i++; } res = s;"),
        3
    );
    assert_eq!(
        eval_int("var s = 0; for (var i = 0; i < 10; i++) { if (i == 5) break; s += 1; } res = s;"),
        5
    );
}

#[test]
fn assignment_and_update_operators() {
    assert_eq!(
        eval_int("var x = 5; x += 2; x *= 3; x -= 1; res = x;"),
        20
    );
    assert_eq!(
        eval_str("var o = %[n: 1]; res = o.n++ + \":\" + o.n + \":\" + ++o.n;"),
        "1:2:3"
    );
    assert_eq!(
        eval_str("var a = [1, 2]; res = a[0]++ + \":\" + a[0];"),
        "1:2"
    );
    assert_eq!(
        eval_str("var a = [1]; res = ++a[0] + \":\" + a[0];"),
        "2:2"
    );
    assert_eq!(
        eval_int("var x = 10; var y = x--; res = x * 100 + y;"),
        910
    );
    // Object member compound assignment evaluates the object once.
    assert_eq!(
        eval_int("var k = 0; function get() { k++; return global.holder; } global.holder = %[v: 10]; get().v += 5; res = holder.v * 10 + k;"),
        151
    );
}

#[test]
fn classes_fields_ctors_methods() {
    assert_eq!(
        eval_int(
            "class Point { var x = 0, y = 0; function Point(a, b) { this.x = a; this.y = b; } function sum() { return this.x + this.y; } }\nvar p = new Point(3, 4); res = p.sum();"
        ),
        7
    );
    // Field initialisers run before the constructor body.
    assert_eq!(
        eval_int("class C { var v = 5; function C() { this.w = this.v + 1; } } var c = new C(); res = c.w;"),
        6
    );
    // Methods are independent closures bound to the instance via `this`.
    assert_eq!(
        eval_int(
            "class Counter { var n = 0; function inc() { this.n = this.n + 1; return this.n; } }\nvar c = new Counter(); c.inc(); res = c.inc();"
        ),
        2
    );
    // Calling a class without `new` also constructs.
    assert_eq!(
        eval_int("class P { var v = 7; } res = (new P()).v;"),
        7
    );
}

#[test]
fn extends_super_methods_and_fields() {
    assert_eq!(
        eval_int(
            "class Base { var a = 1; function Base(x) { this.a = x; } function val() { return this.a; } function tag() { return \"base\"; } }\n\
             class Sub extends Base { var b = 2; function Sub(x) { super.Base(x + 1); this.b = 10; } function tag() { return super.tag() + \"-sub\"; } }\n\
             var s = new Sub(5); res = s.val() * 100 + s.b;"
        ),
        610
    );
    assert_eq!(
        eval_str(
            "class Base { function tag() { return \"base\"; } }\n\
             class Sub extends Base { function tag() { return super.tag() + \"-sub\"; } }\n\
             var s = new Sub(); res = s.tag();"
        ),
        "base-sub"
    );
    // `super.field` reads/writes fall back to the receiver's own field.
    assert_eq!(
        eval_int(
            "class A { var v = 0; function A() { this.v = 3; } }\n\
             class B extends A { function B() { super.A(); } function bump() { super.v = super.v + 1; return this.v; } }\n\
             var b = new B(); res = b.bump() * 10 + b.v;"
        ),
        44
    );
    // A closure nested inside a method keeps the method's `super` target.
    assert_eq!(
        eval_str(
            "class A { function f() { return \"A\"; } }\n\
             class B extends A { function g() { return function () { return super.f(); }; } }\n\
             res = (new B().g())();"
        ),
        "A"
    );
}

#[test]
fn multiple_extends_and_this_based_base_ctors() {
    // Multiple bases: the last base has priority for member lookup, the first
    // base is the `super` target. Base constructors can be called by name via
    // the this-proxy (as KAG3 scripts do).
    assert_eq!(
        eval_int(
            "class A { function A() { this.a = 1; } function who() { return 1; } }\n\
             class B { function B() { this.b = 2; } function who() { return 2; } }\n\
             class C extends A, B { function C() { A(); B(); this.c = 3; } }\n\
             var c = new C(); res = c.a * 100 + c.b * 10 + c.c;"
        ),
        123
    );
    assert_eq!(
        eval_int(
            "class A { function who() { return 1; } } class B { function who() { return 2; } }\n\
             class C extends A, B {} var c = new C(); res = c.who();"
        ),
        2
    );
    // Calling a constructor through its class object uses the caller's
    // `this` (class objects keep their member closures unbound).
    assert_eq!(
        eval_int(
            "class Base { var env; function Base(e) { this.env = e; }\n\
                 property kag { getter() { return env.kag; } }\n\
                 function touch() { kag.before = 1; } }\n\
             class Env { var kag; function Env() { this.kag = %[before: 0]; } }\n\
             class Derived extends Base { function Derived(e) { global.Base.Base(e); this.n = 7; } }\n\
             var env = new Env(); var d = new Derived(env); d.touch();\n\
             res = (d.env === env) * 100 + (typeof global.Base.env == \"undefined\") * 10 + d.kag.before;"
        ),
        111
    );
}

#[test]
fn instanceof_checks_class_chain_and_builtins() {
    assert_eq!(
        eval_int(
            "class Animal {} class Dog extends Animal {} var d = new Dog();\n\
             res = (d instanceof \"Dog\") + (d instanceof \"Animal\") + (d instanceof \"Object\") + (d instanceof \"Cat\");"
        ),
        3
    );
    assert_eq!(
        eval_int(
            "class Animal {} class Dog extends Animal {} var d = new Dog();\n\
             res = (1 instanceof \"Number\") + (\"x\" instanceof \"String\") + ([1] instanceof \"Array\") + (void instanceof \"Object\") + (d instanceof \"Number\");"
        ),
        3
    );
    assert_eq!(
        eval_int(
            "class Animal {} class Dog extends Animal {} var d = new Dog();\n\
             res = (d instanceof Dog) + (%[] instanceof Dog);"
        ),
        1
    );
}

#[test]
fn try_catch_and_throw() {
    assert_eq!(
        eval_str("try { throw \"boom\"; } catch (e) { res = \"caught:\" + e; }"),
        "caught:boom"
    );
    assert_eq!(
        eval_str("try { var x = 1 % 0; res = \"no\"; } catch (e) { res = \"err:\" + e.message; }"),
        "err:division by zero"
    );
    // Exception from a nested function call unwinds to the caller's catch.
    assert_eq!(
        eval_str(
            "function boom() { throw \"deep\"; }\ntry { boom(); res = \"no\"; } catch (e) { res = e; }"
        ),
        "deep"
    );
    // Nested try: inner catch wins.
    assert_eq!(
        eval_str(
            "try { try { throw \"inner\"; } catch (e) { throw \"re:\" + e; } } catch (e) { res = e; }"
        ),
        "re:inner"
    );
    // try body completes normally.
    assert_eq!(
        eval_int("res = 0; try { res = 1; } catch (e) { res = 2; }"),
        1
    );
}

#[test]
fn uncaught_errors_are_returned() {
    assert!(tjs2::run("var x = 1 \\ 0;").is_err());
    let err = tjs2::run("throw \"fatal\";").unwrap_err();
    assert!(err.contains("fatal"), "unexpected error: {}", err);
}

#[test]
fn math_builtins() {
    assert_eq!(
        eval_int("res = Math.floor(7 / 2) == 3 && Math.max(3, 9) == 9 && Math.min(3, 9) == 3;"),
        1
    );
    assert_eq!(
        eval_int("res = Math.abs(-4) == 4 && Math.sqrt(9) == 3 && Math.pow(2, 10) == 1024;"),
        1
    );
    assert!(matches!(eval("res = Math.PI;"), Value::Real(r) if (r - std::f64::consts::PI).abs() < 1e-12));
    assert!(matches!(eval("res = Math.random();"), Value::Real(r) if (0.0..1.0).contains(&r)));
}

#[test]
fn compile_errors_report_lines() {
    let e = compile("var x = ;").unwrap_err();
    assert!(e.to_string().contains("line 1"), "error: {}", e);
    let e = compile("var x = 1;\nvar y = (2;").unwrap_err();
    assert!(e.line >= 2, "error: {}", e);
}

#[test]
fn finally_runs_on_normal_catch_and_abrupt_paths() {
    assert_eq!(
        eval_str(
            "var log = [];\n\
             try { log.push(\"t\"); } catch (e) { log.push(\"c\"); } finally { log.push(\"f\"); }\n\
             res = log.join(\",\");"
        ),
        "t,f"
    );
    assert_eq!(
        eval_str(
            "var log = [];\n\
             try { try { throw \"boom\"; } finally { log.push(\"inner\"); } } catch (e) { log.push(\"outer:\" + e); }\n\
             res = log.join(\",\");"
        ),
        "inner,outer:boom"
    );
    assert_eq!(
        eval_str(
            "var glog = [];\n\
             function f() { try { glog.push(\"t\"); return \"ret\"; } finally { glog.push(\"f\"); } }\n\
             res = f() + \":\" + glog.join(\",\");"
        ),
        "ret:t,f"
    );
    assert_eq!(
        eval_str("function f() { try { return \"try\"; } finally { return \"finally\"; } } res = f();"),
        "finally"
    );
    assert_eq!(
        eval_str(
            "var log = [];\n\
             for (var i = 0; i < 3; i++) {\n\
               try {\n\
                 if (i == 1) continue;\n\
                 if (i == 2) break;\n\
                 log.push(\"body\" + i);\n\
               } finally { log.push(\"f\" + i); }\n\
               log.push(\"after\" + i);\n\
             }\n\
             res = log.join(\",\");"
        ),
        "body0,f0,after0,f1,f2"
    );
    assert_eq!(
        eval_str(
            "var log = [];\n\
             switch (1) { case 1: try { log.push(\"case\"); break; } finally { log.push(\"f\"); } }\n\
             log.push(\"end\");\n\
             res = log.join(\",\");"
        ),
        "case,f,end"
    );
    assert_eq!(
        eval_str(
            "function f() { try { throw \"a\"; } finally { throw \"b\"; } }\n\
             try { f(); } catch (e) { res = e; }"
        ),
        "b"
    );
    assert_eq!(
        eval_str("try { throw \"x\"; } catch { res = \"caught\"; }"),
        "caught"
    );
    assert_eq!(
        eval_str("try { throw \"x\"; } catch () { res = \"caught\"; }"),
        "caught"
    );
}

#[test]
fn regex_literal_and_native_regexp_class() {
    assert_eq!(
        eval_str(
            "var m = /^;\\s*(.*?)\\s*=(.*)$/.match(\";  foo = bar\");\n\
             res = m.count + \":\" + m[1] + \":\" + m[2];"
        ),
        "3:foo: bar"
    );
    assert_eq!(
        eval_int("res = /ab+c/.test(\"xabbc\") + /ab+c/.test(\"ac\");"),
        1
    );
    assert_eq!(eval_int("res = /abc/.match(\"xyz\").count;"), 0);
    assert_eq!(
        eval_str("res = \"a1b2c3\".replace(/\\d/g, \"_\");"),
        "a_b_c_"
    );
    assert_eq!(
        eval_str("res = \"\\t\\tx\".replace(/^\\t+/g, \"\");"),
        "x"
    );
    assert_eq!(
        eval_str(
            "var r = new RegExp(\"b+\", \"g\");\n\
             res = r.replace(\"abbbc\", \"_\");"
        ),
        "a_c"
    );
    assert_eq!(
        eval_int("res = (/a/ instanceof \"RegExp\") + (/a/ instanceof \"Object\");"),
        2
    );
    assert_eq!(
        eval_str(
            "var r = new RegExp(); r.compile(\"a+\", \"g\");\n\
             var m1 = r.exec(\"aXa\");\n\
             var m2 = r.exec(\"aXa\");\n\
             res = m1[0] + \":\" + m2[0] + \":\" + r.lastIndex;"
        ),
        "a:a:3"
    );
}

#[test]
fn comma_operator_and_expression_if() {
    assert_eq!(
        eval_str(
            "var log = [];\n\
             function rec(v) { log.push(v); }\n\
             rec(\"a\"), rec(\"b\");\n\
             rec(\"c\") if false;\n\
             rec(\"d\") if 1;\n\
             res = log.join(\",\");"
        ),
        "a,b,d"
    );
    assert_eq!(eval_int("res = (1, 2, 3);"), 3);
    assert_eq!(
        eval_int("var flag = 5; flag = 9 if false; res = flag;"),
        5
    );
}

#[test]
fn invalidate_isvalid_delete_and_finalize() {
    assert_eq!(
        eval_str(
            "var log = [];\n\
             var o = %[ finalize: function() { log.push(\"fin\"); } ];\n\
             var before = o isvalid;\n\
             var r1 = invalidate o;\n\
             var after = o isvalid;\n\
             var r2 = invalidate o;\n\
             res = before + \":\" + r1 + \":\" + after + \":\" + r2 + \":\" + log.join(\",\") + \":\" + (void isvalid);"
        ),
        "1:1:0:0:fin:1"
    );
    assert_eq!(
        eval_int(
            "var out = %[ v: 0 ];\n\
             class A { var done = 0; function A() {} function finalize() { done += 1; } }\n\
             class B extends A { function B() { super.A(); } function finalize() { super.finalize(...); done += 10; out.v = done; } }\n\
             var b = new B(); invalidate b;\n\
             res = out.v;"
        ),
        11
    );
    assert_eq!(
        eval_int(
            "var o = %[ a: 1, b: 2 ];\n\
             var r1 = delete o.a;\n\
             var r2 = delete o[\"b\"];\n\
             var r3 = delete o.a;\n\
             res = r1 * 100 + r2 * 10 + r3;"
        ),
        110
    );
}

#[test]
fn charcode_casts_and_swap_operators() {
    assert_eq!(eval_int("res = #'A' + #\"hello\" + #\"\";"), 65 + 104);
    assert_eq!(
        eval_str("var s = \"abc\"; res = #s[1] + \":\" + $(35) + \":\" + $(66);"),
        "98:#:B"
    );
    assert_eq!(
        eval_int("res = int \"42\" + int(\"0x10\") + int 3.9;"),
        42 + 16 + 3
    );
    assert!(matches!(eval("res = real \"2.5\";"), Value::Real(r) if r == 2.5));
    assert_eq!(eval_str("res = (string) 123;"), "123");
    assert_eq!(
        eval_str("function f() { var a = \"x\", b = \"y\"; a <-> b; return a + b; } res = f();"),
        "yx"
    );
    assert_eq!(
        eval_int("function f(a, b) { a <-> b; return a * 10 + b; } res = f(1, 2);"),
        21
    );
}

#[test]
fn incontextof_binds_this() {
    assert_eq!(
        eval_int(
            "var o = %[ base: 40, add: function(a, b) { return this.base + a + b; } ];\n\
             var bound = o.add incontextof o;\n\
             res = bound(1, 1);"
        ),
        42
    );
    assert_eq!(
        eval_int(
            "function f(x) { return this.v + x; }\n\
             var o = %[ v: 20 ];\n\
             res = (f incontextof o)(22);"
        ),
        42
    );
}

#[test]
fn incontextof_binds_class_property_this() {
    assert_eq!(
        eval_int(
            "class Box {\n\
                 var v;\n\
                 function Box(x) { v = x; }\n\
                 property doubled { getter { return v * 2; } setter(x) { v = x >> 1; } }\n\
             }\n\
             var b = new Box(21);\n\
             var d = (Box incontextof b).doubled;\n\
             (Box incontextof b).doubled = 20;\n\
             res = d + b.v;"
        ),
        52
    );
}

#[test]
fn derived_property_overrides_base_field_initializer_order() {
    assert_eq!(
        eval_int(
            "class Base {\n\
                 var x = 1;\n\
                 var y = 2;\n\
             }\n\
             class Derived extends Base {\n\
                 property x { getter { return 7; } }\n\
             }\n\
             var d = new Derived();\n\
             res = d.x * 10 + d.y;"
        ),
        72
    );
}

#[test]
fn default_parameters_and_adjacent_strings() {
    assert_eq!(
        eval_int("function f(a, b = 10) { return a + b; } res = f(1) + f(1, 2) + f(1, void);"),
        11 + 3 + 11
    );
    assert_eq!(
        eval_int("function f(a = 2, b = a * 3) { return b; } res = f() + f(1) + f(1, 5);"),
        6 + 3 + 5
    );
    assert_eq!(eval_str("res = \"a\" \"b\"\n \"c\";"), "abc");
}

#[test]
fn switch_fallthrough_default_and_break() {
    assert_eq!(
        eval_str(
            "var r = \"\";\n\
             switch (2) { case 1: r += \"a\"; case 2: r += \"b\"; case 3: r += \"c\"; break; default: r += \"d\"; }\n\
             res = r;"
        ),
        "bc"
    );
    assert_eq!(
        eval_str(
            "var r = \"\";\n\
             switch (\"x\") { case \"a\": r += \"a\"; default: r += \"d\"; case \"b\": r += \"b\"; }\n\
             res = r;"
        ),
        "db"
    );
    assert_eq!(
        eval_int(
            "var s = 0;\n\
             for (var i = 0; i < 3; i++) { switch (i) { case 1: continue; default: s += i; } s += 10; }\n\
             res = s;"
        ),
        22
    );
}

#[test]
fn with_statement_and_leading_dot_members() {
    assert_eq!(
        eval_int(
            "var o = %[ x: 5, add: function(n) { return this.x + n; } ];\n\
             var r = 0;\n\
             with (o) {\n\
               .x *= 2;\n\
               .x++;\n\
               r = .add(1);\n\
             }\n\
             res = r * 10 + o.x;"
        ),
        131
    );
}

#[test]
fn script_property_accessors_and_super() {
    assert_eq!(
        eval_int(
            "class A {\n\
               var _v = 0;\n\
               function A(x) { _v = x; }\n\
               property v {\n\
                 getter { return _v; }\n\
                 setter(x) { _v = x * 2; }\n\
               }\n\
             }\n\
             var a = new A(3);\n\
             var g1 = a.v;\n\
             a.v = 10;\n\
             res = g1 * 100 + a.v;"
        ),
        320
    );
    assert_eq!(
        eval_int(
            "class Base {\n\
               var _x = 0;\n\
               function Base(v) { _x = v; }\n\
               property x {\n\
                 getter { return _x; }\n\
                 setter(v) { _x = v + 1; }\n\
               }\n\
             }\n\
             class Sub extends Base {\n\
               function Sub(v) { super.Base(v); }\n\
               property x {\n\
                 setter(v) { super.x = v * 2; }\n\
                 getter { return super.x * 10; }\n\
               }\n\
             }\n\
             var s = new Sub(4);\n\
             var before = s.x;\n\
             s.x = 5;\n\
             res = before + 100 + s.x;"
        ),
        250
    );
    assert_eq!(
        eval_int("property lucky { getter { return 7; } }\nres = lucky;"),
        7
    );
}

#[test]
fn class_body_statements_computed_keys_and_misc_syntax() {
    assert_eq!(
        eval_str(
            "class C {\n\
               var a = \"x\"\n\
                       \"y\";\n\
               var b = \"z\";\n\
               a += b;\n\
               function C() {}\n\
             }\n\
             res = (new C()).a;"
        ),
        "xyz"
    );
    assert_eq!(
        eval_int(
            "var k = \"ab\";\n\
             var o = %[ k + \"c\" => 42, \"x\": 1 ];\n\
             res = o[\"abc\"] + o.x;"
        ),
        43
    );
    assert_eq!(
        eval_int(
            "function f(a, b) { return (a === void ? 10 : a) + (b === void ? 20 : b); }\n\
             res = f(1, , 3) + f(1,);"
        ),
        42
    );
    assert_eq!(
        eval_int("var f = function { return 7; }; res = f();"),
        7
    );
}

#[test]
fn native_builtin_classes_are_instances_of_their_classes() {
    assert_eq!(
        eval_int(
            "res = ([1] instanceof \"Array\") + (%[a:1] instanceof \"Dictionary\") + ((new Date()) instanceof \"Date\") + ((new Exception(\"x\")) instanceof \"Exception\") + ((/x/) instanceof \"RegExp\");"
        ),
        5
    );
}

#[test]
fn native_array_class_methods() {
    assert_eq!(
        eval_str(
            "var a = [1, 2, 3];\n\
             var c1 = a.count;\n\
             a.length = 5;\n\
             var c2 = a.count;\n\
             res = c1 + \":\" + c2 + \":\" + (a[4] === void);"
        ),
        "3:5:1"
    );
    assert_eq!(
        eval_str(
            "var a = [];\n\
             a.split(\"(), \", \"1, 2,(x y)\", void, true);\n\
             res = a.count + \":\" + a.join(\"|\");"
        ),
        "4:1|2|x|y"
    );
    assert_eq!(
        eval_str(
            "var a = [3, 1, 2];\n\
             a.sort();\n\
             var s1 = a.join(\",\");\n\
             a.sort(\"-\");\n\
             var s2 = a.join(\",\");\n\
             a.reverse();\n\
             var s3 = a.join(\",\");\n\
             res = s1 + \"/\" + s2 + \"/\" + s3;"
        ),
        "1,2,3/3,2,1/1,2,3"
    );
    assert_eq!(
        eval_int(
            "var a = [1, 2, 2, 3];\n\
             var removed = a.remove(2);\n\
             a.insert(1, 9);\n\
             var found = a.find(3);\n\
             a.add(5);\n\
             a.erase(0);\n\
             res = removed * 1000 + found * 100 + a.count * 10 + a[0];"
        ),
        2239
    );
    assert_eq!(
        eval_str(
            "var a = [1];\n\
             var b = [4, 5];\n\
             a.assign(b);\n\
             var s1 = a.join(\",\");\n\
             var d = %[ k: 7 ];\n\
             a.assign(d);\n\
             var s2 = a.join(\",\");\n\
             a.clear();\n\
             res = s1 + \"/\" + s2 + \"/\" + a.count;"
        ),
        "4,5/k,7/0"
    );
}

#[test]
fn native_dictionary_class_and_assign() {
    assert_eq!(
        eval_str(
            "var d = new Dictionary();\n\
             d.a = 1;\n\
             var d2 = %[ x: 10, y: 20 ];\n\
             (Dictionary.assign incontextof d)(d2);\n\
             var s1 = d.x + \",\" + d.y;\n\
             (Dictionary.assign incontextof d)(%[ z: 30 ], false);\n\
             var s2 = d.x + \",\" + d.y + \",\" + d.z;\n\
             (Dictionary.clear incontextof d)();\n\
             res = s1 + \"/\" + s2 + \"/\" + (d.x === void);"
        ),
        "10,20/10,20,30/1"
    );
    assert_eq!(
        eval_int(
            "var d = %[];\n\
             (Dictionary.assign incontextof d)([\"key\", 42]);\n\
             res = (d.assign === void ? 1 : 0) + (Dictionary.assign !== void ? 1 : 0) + d.key;"
        ),
        44
    );
}

#[test]
fn native_exception_class() {
    assert_eq!(
        eval_str(
            "try { throw new Exception(\"boom\", \"trace!\"); } catch (e) { res = e.message + \":\" + e.trace + \":\" + (e instanceof \"Exception\"); }"
        ),
        "boom:trace!:1"
    );
}

#[test]
fn native_date_class() {
    assert_eq!(
        eval_str(
            "var d = new Date(2020, 4, 6, 7, 8, 9);\n\
             res = d.getYear() + \"-\" + (d.getMonth() + 1) + \"-\" + d.getDate() + \" \" + d.getHours() + \":\" + d.getMinutes() + \":\" + d.getSeconds() + \":\" + d.getDay();"
        ),
        "2020-5-6 7:8:9:3"
    );
    assert_eq!(
        eval_int("var e = new Date(\"1970/01/02 00:00:01\"); res = e.getTime();"),
        86401
    );
    assert_eq!(
        eval_str(
            "var d = new Date(2000, 0, 1, 0, 0, 0);\n\
             d.setYear(2001); d.setMonth(1); d.setDate(3); d.setHours(4); d.setMinutes(5); d.setSeconds(6);\n\
             res = d.getYear() + \"/\" + d.getMonth() + \"/\" + d.getDate() + \" \" + d.getHours() + \":\" + d.getMinutes() + \":\" + d.getSeconds();"
        ),
        "2001/1/3 4:5:6"
    );
    assert_eq!(
        eval_int("var d = new Date(); d.parse(\"2000/01/01 00:00:00\"); res = d.getTime();"),
        946_684_800
    );
}

#[test]
fn native_math_and_random_generator() {
    assert_eq!(
        eval_int(
            "var rg = new Math.RandomGenerator(12345);\n\
             var a = rg.random32();\n\
             rg.randomize(12345);\n\
             var b = rg.random32();\n\
             res = (a === b) + (a >= 0) + (rg.random() >= 0 && rg.random() < 1);"
        ),
        3
    );
    assert_eq!(
        eval_str(
            "var rg = new Math.RandomGenerator(7);\n\
             var r1 = rg.random32();\n\
             var snap = rg.serialize();\n\
             var next1 = rg.random32();\n\
             var rg2 = new Math.RandomGenerator(snap);\n\
             var r2 = rg2.random32();\n\
             res = (next1 === r2) + \":\" + snap.next;"
        ),
        "1:1"
    );
}

#[test]
fn static_native_members_are_hidden_on_instances() {
    assert_eq!(
        eval_int(
            "var m = new Math();\n\
             res = (Math.PI > 3.14) + ((m.PI === void) ? 1 : 0) + ((m.abs === void) ? 1 : 0);"
        ),
        3
    );
    assert_eq!(
        eval_int(
            "var re = new RegExp(\"a(b)\");\n\
             var ok = re.test(\"zab\");\n\
             res = (RegExp.last === re) + ((re.last === void) ? 1 : 0) + (ok ? 1 : 0);"
        ),
        3
    );
}

#[test]
fn octet_pack_and_unpack() {
    assert_eq!(
        eval_str(
            "var o = [65, 66, 255].pack(\"C3\");\n\
             res = o.length + \":\" + o[0] + \":\" + o[1] + \":\" + o[2];"
        ),
        "3:65:66:255"
    );
    assert_eq!(
        eval_str(
            "var o = [258, 0x01020304].pack(\"nN\");\n\
             var u = o.unpack(\"nN\");\n\
             res = u[0] + \":\" + u[1];"
        ),
        "258:16909060"
    );
    assert_eq!(
        eval_str(
            "var o = [1, 2.5, \"ABC\", -5].pack(\"cfA4c\");\n\
             var u = o.unpack(\"cfA4c\");\n\
             res = u[0] + \":\" + u[1] + \":\" + u[2] + \":\" + u[3];"
        ),
        "1:2.5:ABC :-5"
    );
    assert_eq!(
        eval_str(
            "var o = [\"414243\"].pack(\"H6\");\n\
             var u = o.unpack(\"H6\");\n\
             res = o.length + \":\" + u[0];"
        ),
        "3:414243"
    );
    assert_eq!(
        eval_str(
            "var o = [\"10100000\"].pack(\"B8\");\n\
             var u = o.unpack(\"B8\");\n\
             res = u[0].length + \":\" + u[0];"
        ),
        "8:10100000"
    );
    assert_eq!(
        eval_str(
            "var o = [\"QUJD\"].pack(\"m\");\n\
             var u = o.unpack(\"m\");\n\
             res = u[0];"
        ),
        "QUJD"
    );
    assert_eq!(
        eval_str(
            "var o = [1, 0].pack(\"C@4\");\n\
             var u = o.unpack(\"C4\");\n\
             res = u.join(\",\");"
        ),
        "1,0,0,0"
    );
    assert_eq!(
        eval_int(
            "var o = [0x12345678].pack(\"i\");\n\
             var u = o.unpack(\"i\");\n\
             res = u[0];"
        ),
        305419896
    );
}

#[test]
fn rest_parameters_and_argument_expansion() {
    assert_eq!(
        eval_str(
            "function f(a, rest *) { return a + \":\" + rest.count + \":\" + rest.join(\",\"); }\n\
             res = f(1, 2, 3, 4);"
        ),
        "1:3:2,3,4"
    );
    assert_eq!(
        eval_int(
            "function g(a, *) { return h(a, *); }\n\
             function h(a, b, c) { return a * 100 + b * 10 + c; }\n\
             res = g(1, 2, 3);"
        ),
        123
    );
    assert_eq!(
        eval_int(
            "function sum(a, b, c) { return a + b + c; }\n\
             var arr = [1, 2, 3];\n\
             res = sum(arr *);"
        ),
        6
    );
    assert_eq!(
        eval_int(
            "function j(a, b, c, d) { return a * 1000 + b * 100 + c * 10 + d; }\n\
             var arr = [2, 3];\n\
             res = j(1, arr *, 4);"
        ),
        1234
    );
    // Unnamed rest base defaults to 0: `h(*)` forwards all incoming args.
    assert_eq!(
        eval_int(
            "function h(a, b, c) { return a * 100 + b * 10 + c; }\n\
             function g(a) { return h(*); }\n\
             res = g(1, 2, 3);"
        ),
        123
    );
}

#[test]
fn const_debugger_const_literals_and_raw_operators() {
    assert_eq!(
        eval_int(
            "const k = 10; var s = 0; for (const i = 0; i < 3; i++) s += i;\n\
             res = k + s + (function() { debugger; return 1; })();"
        ),
        14
    );
    assert_eq!(
        eval_str("res = (const)[\"a\", \"b\"].join(\"-\") + \":\" + (const)%[ x: 1 ].x;"),
        "a-b:1"
    );
    assert_eq!(
        eval_int("var o = %[ v: 5 ];\n res = (&o.v);"),
        5
    );
    // Reference TJS2: unary '*' forces a default-property get, which a plain
    // Dictionary does not provide (TJS_E_INVALIDTYPE).
    assert_eq!(
        eval_str(
            "var o = %[ wrap: %[ n: 7 ] ];\n\
             try { res = \"v=\" + (*o.wrap).n; } catch (e) { res = e.message; }"
        ),
        "Not a function or invalid method/property type"
    );
    assert_eq!(
        eval_int(
            "class C { var _v = 0; function C() {} property v { getter { return _v; } setter(x) { _v = x; } } }\n\
             var c = new C();\n\
             c.v = 3;\n\
             (&c._v) = 9;\n\
             res = c.v;"
        ),
        9
    );
}

#[test]
fn invalidated_objects_reject_member_access() {
    assert_eq!(
        eval_str(
            "var o = %[ x: 1 ];\n\
             invalidate o;\n\
             try { var v = o.x; res = \"no\"; } catch (e) { res = e.message; }"
        ),
        "invalid object"
    );
    assert_eq!(
        eval_str(
            "var box = %[ s: \"\" ];\n\
             var o = %[ finalize: function() { box.s += \"f\"; invalidate this; } ];\n\
             invalidate o;\n\
             res = box.s + \":\" + (o isvalid);"
        ),
        "f:0"
    );
}

#[test]
fn super_dynamic_index_access() {
    assert_eq!(
        eval_int(
            "class Base {\n\
               var vals = 0;\n\
               function Base() { vals = 5; }\n\
               function fn(a) { return a + 10; }\n\
             }\n\
             class Sub extends Base {\n\
               function Sub() { super.Base(); }\n\
               function getv(k) { return super[k]; }\n\
               function setv(k, v) { super[k] = v; }\n\
               function incv(k) { return super[k]++; }\n\
               function callm(k, a) { return super[k](a); }\n\
             }\n\
             var s = new Sub();\n\
             var before = s.incv(\"vals\");\n\
             s.setv(\"vals\", s.getv(\"vals\") + 2);\n\
             res = before * 100 + s.getv(\"vals\") * 10 + (s.callm(\"fn\", 32) - 40);"
        ),
        582
    );
}

#[test]
fn super_dynamic_member_lookup_stays_unbound() {
    // Reading a member through "super[...]" yields an unbound function
    // (ObjThis == NULL), so calling it later uses the caller's "this".
    // KAG's BaseConductor caches "super[clsnames[pos]]" as a constructor.
    assert_eq!(
        eval_str(
            r#"class Base {
  var v = 0;
  function Base(x) { v = x; }
}
class Sub extends Base {
  function Sub(x) {
    var names = ["Base"];
    var ctor;
    if (typeof super[names[0]] == "Object") ctor = super[names[0]];
    ctor(x);
  }
}
var a = new Sub(1);
var b = new Sub(2);
res = a.v + ":" + b.v;"#
        ),
        "1:2"
    );
}
#[test]
fn new_honours_replaced_class_constructor() {
    // PreRenderFontEx swaps global.KAGLayer.KAGLayer with a wrapper function;
    // "new KAGLayer(...)" must invoke the replaced constructor member.
    assert_eq!(
        eval_str(
            r#"class Base {
  var v = 0;
  function Base(x) { this.v = x; }
}
class PreRender {
  function PreRender(inst) { this.inst = inst; }
}
with (PreRender) {
  .KAGLayerConstructor = function(x) {
    with (PreRender) {
      .KAGLayerConstructor(x);
    }
    this._pre = new PreRender(this);
  };
  .KAGLayerConstructor <-> global.Base.Base;
}
var a = new Base(7);
res = a.v + ":" + ((a._pre !== void && a._pre.inst == a) ? "1" : "0");"#
        ),
        "7:1"
    );
}

#[test]
fn conditional_function_decl_in_class_body_is_member() {
    // Function declarations nested in class-body statements are registered
    // as class members at compile time, regardless of the condition.
    assert_eq!(
        eval_str(
            r#"var chose_novel = 1;
class Plugin {
  var selected = "";
  function Plugin() {
    if (chose_novel) selected = onReturnButtonClick();
  }
  if (chose_novel) {
    function onReturnButtonClick() { return "back"; }
  }
}
var p = new Plugin();
res = p.selected;"#
        ),
        "back"
    );
    assert_eq!(
        eval_int(
            r#"var chose_novel = 0;
class Plugin {
  function Plugin() {}
  if (chose_novel) {
    function hidden() { return 42; }
  }
}
var p = new Plugin();
res = p.hidden();"#
        ),
        42
    );
}

#[test]
fn switch_uses_normal_comparison() {
    assert_eq!(
        eval_str(
            "switch (\";1\") { case 1: res = \"int\"; break; default: res = \"no\"; }\n\
             res = res + \":\";\n\
             switch (\"1\") { case 1: res = res + \"loose\"; break; default: res = res + \"no\"; }"
        ),
        "no:loose"
    );
}

#[test]
fn expression_mode_eval_returns_value() {
    let program = tjs2::compile_expression("1 + 2 * 3", true).unwrap();
    let mut vm = Vm::new(program);
    assert!(matches!(vm.run().unwrap(), Value::Integer(7)));

    let program = tjs2::compile_expression("\"_24_4\" != \"_24_5\"", true).unwrap();
    let mut vm = Vm::new(program);
    assert!(matches!(vm.run().unwrap(), Value::Integer(1)));

    let program = tjs2::compile_expression("res = 5", false).unwrap();
    let mut vm = Vm::new(program);
    vm.put_global("res", Value::Void);
    assert!(matches!(vm.run().unwrap(), Value::Void));
    assert!(matches!(vm.get_global("res"), Value::Integer(5)));
}

#[test]
fn binary_structured_storage_roundtrip() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let prog = compile(
        "var res;\nvar d = %[\"a\" => 1, \"b\" => [2, \"x\", %[\"k\" => 2.5]], \"s\" => \"テスト\", \"o\" => [1,2].pack(\"C2\"), \"n\" => void, \"neg\" => -7];\n\
         var rs = (Dictionary.saveStruct incontextof d)(\"d.bin\", \"b\");\n\
         var d2 = %[\"old\" => 9];\n\
         var rl = (Dictionary.loadStruct incontextof d2)(\"d.bin\", \"b\");\n\
         var arr = [1, 2.5, \"z\", %[\"q\" => 3], [4, 5]];\n\
         var ra = arr.saveStruct(\"a.bin\", \"b\");\n\
         var a2 = [99];\n\
         var rla = a2.loadStruct(\"a.bin\", \"b\");\n\
         var direct = Dictionary.loadStruct(\"d.bin\", \"b\");\n\
         var linfo = (rl === d2) + \":\" + d2.old + \":\" + d2.a + \":\" + d2.b[2].k + \":\" + d2.s + \":\" + d2.o.length + \":\" + d2.o[1] + \":\" + (d2.n === void) + \":\" + d2.neg;\n\
         var ainfo = (rla === a2) + \":\" + a2.length + \":\" + a2[0] + \":\" + a2[1] + \":\" + a2[2] + \":\" + a2[3].q + \":\" + a2[4][1];\n\
         var w1 = 0; try { (Dictionary.loadStruct incontextof d2)(\"a.bin\", \"b\"); } catch(e) { w1 = e.message; }\n\
         var w2 = 0; try { a2.loadStruct(\"d.bin\", \"b\"); } catch(e) { w2 = e.message; }\n\
         var miss = 0; try { (Dictionary.loadStruct incontextof d2)(\"missing.bin\", \"b\"); } catch(e) { miss = 1; }\n\
         res = (rs === d) + \":\" + linfo + \"|\" + (ra === arr) + \":\" + ainfo\n\
             + \"|\" + direct.a + \":\" + direct.b[0] + \":\" + direct.s + \":\" + direct.o[0]\n\
             + \"|\" + w1 + \":\" + w2 + \":\" + miss;",
    )
    .unwrap();
    let mut vm = Vm::new(prog);
    let (sr, srt, sw, swt, srb, swb) = (
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
    );
    vm.set_io(tjs2::VmIo {
        read: Box::new(move |name| sr.lock().unwrap().get(name).cloned()),
        read_text: Box::new(move |name, _mode| {
            srt.lock()
                .unwrap()
                .get(name)
                .map(|b| String::from_utf8_lossy(b).into_owned())
        }),
        write: Box::new(move |name, data| {
            sw.lock().unwrap().insert(name.to_string(), data.to_vec());
            Ok(())
        }),
        write_text: Box::new(move |name, text, _mode| {
            swt.lock()
                .unwrap()
                .insert(name.to_string(), text.as_bytes().to_vec());
            Ok(())
        }),
        read_bin: Box::new(move |name, mode| {
            let map = srb.lock().unwrap();
            let bytes = map.get(name)?.clone();
            if let Some(pos) = mode.find('o') {
                let digits: String = mode[pos + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                let ofs: usize = digits.parse().unwrap_or(0);
                Some(bytes.get(ofs..).unwrap_or(&[]).to_vec())
            } else {
                Some(bytes)
            }
        }),
        write_bin: Box::new(move |name, data, mode| {
            let mut map = swb.lock().unwrap();
            if let Some(pos) = mode.find('o') {
                let digits: String = mode[pos + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                let ofs: usize = digits.parse().unwrap_or(0);
                let buf = map.entry(name.to_string()).or_default();
                if buf.len() < ofs {
                    buf.resize(ofs, 0);
                }
                let end = ofs + data.len();
                if buf.len() < end {
                    buf.resize(end, 0);
                }
                buf[ofs..end].copy_from_slice(data);
            } else {
                map.insert(name.to_string(), data.to_vec());
            }
            Ok(())
        }),
    });
    vm.run().unwrap();
    let res = match vm.get_global("res") {
        Value::String(s) => s.to_string(),
        other => panic!("expected string, got {:?}", other),
    };
    assert_eq!(
        res,
        "1:1::1:2.5:テスト:2:2:1:-7|1:1:5:1:2.5:z:3:5|1:2:テスト:1|Invalid argument:Invalid argument:1"
    );
    let map = store.lock().unwrap();
    assert_eq!(&map["d.bin"][..8], b"KBAD100\0");
    assert_eq!(&map["a.bin"][..8], b"KBAD100\0");
}

#[test]
fn array_negative_indices_follow_reference_semantics() {
    assert_eq!(
        eval_str(
            "var a = [\"a\", \"b\", \"c\"];\n\
             var r = a[-1] + a[-3] + (a[-4] === void);\n\
             a[-1] = \"z\";\n\
             res = r + \":\" + a.join(\",\");"
        ),
        "ca1:a,b,z"
    );
}

#[test]
fn object_strings_use_unique_closure_identity() {
    // `(string)obj` mirrors TJSObjectToString: distinct live objects get
    // distinct keys in a Dictionary (allActions is keyed by target objects).
    assert_eq!(
        eval_str(
            "var d = %[];\n\
             var k1 = %[]; var k2 = %[];\n\
             d[k1] = 11; d[k2] = 22;\n\
             var s1 = (string)k1;\n\
             var s2 = (string)k2;\n\
             res = d[k1] + \":\" + d[k2] + \":\" + (s1 != s2) + \":\" + s1.substring(0, 8);"
        ),
        "11:22:1:(object "
    );
    assert_eq!(
        eval_int("var a = %[]; var b = %[]; var d = %[]; d[a] = (string)a; res = (d[b] === void) ? 1 : 0;"),
        1
    );
}

#[test]
fn class_field_initializers_do_not_rerun_on_super_ctor_call() {
    assert_eq!(
        eval_str(
            "class Base {\n\
               var x = 1;\n\
               var base_ctor_ran = 0;\n\
               function Base() { base_ctor_ran = 1; }\n\
             }\n\
             class Sub extends Base {\n\
               var x = 2;\n\
               function Sub() { super.Base(); }\n\
             }\n\
             var s = new Sub();\n\
             res = s.x + \":\" + s.base_ctor_ran;"
        ),
        "2:1"
    );
}

#[test]
fn class_field_initializers_run_without_super_call() {
    assert_eq!(
        eval_str(
            "class Base {\n\
               var a = 5;\n\
               function Base() { a = 6; }\n\
             }\n\
             class Sub extends Base {\n\
               var b = 7;\n\
               function Sub() {}\n\
             }\n\
             var s = new Sub();\n\
             res = s.a + \":\" + s.b;"
        ),
        "5:7"
    );
}

#[test]
fn derived_method_overrides_base_in_mixed_hierarchy() {
    assert_eq!(
        eval_str(
            "class Base {\n\
               var v = 1;\n\
               function f() { return \"base\" + v; }\n\
             }\n\
             class Sub extends Base {\n\
               var v = 2;\n\
               function f() { return \"sub\" + v; }\n\
               function g() { return super.f(); }\n\
             }\n\
             var s = new Sub();\n\
             res = s.f() + \":\" + s.g();"
        ),
        "sub2:base2"
    );
}

#[test]
fn dictionary_context_resolves_global_keyword_and_literals() {
    // `.name` and `global` inside an incontextof-Dictionary callback must use
    // the real global object, not the dictionary `this` (which returns void
    // for missing members).
    assert_eq!(
        eval_str(
            "global.gv = 5;\n\
             var d = %[];\n\
             res = (function() { return global.gv + \":\" + .gv; } incontextof d)();"
        ),
        "5:5"
    );
    assert_eq!(
        eval_int(
            "var d = %[];\n\
             res = (function() { return [1, 2].count * 10 + %[x: 3].x; } incontextof d)();"
        ),
        23
    );
}

#[test]
fn preprocessor_vars_are_per_vm() {
    // `tTJS::PPValues` belong to one script engine: @set persists across
    // script compilations in the same VM (Initialize.tjs sets PACKED/DEBUG
    // before KAGLoadScript compiles the system scripts).
    let mut vm1 = Vm::new(compile("").expect("compile empty"));
    vm1.eval_source(
        "@set(TJS_PP_VM_TEST = 1)\n\
         var a = 0;\n\
         @if (TJS_PP_VM_TEST)\n\
         a = 1;\n\
         @endif\n",
    )
    .expect("vm1 first script");
    assert!(matches!(vm1.get_global("a"), Value::Integer(1)));
    vm1.eval_source(
        "var b = 0;\n\
         @if (TJS_PP_VM_TEST)\n\
         b = 1;\n\
         @endif\n",
    )
    .expect("vm1 second script");
    assert!(matches!(vm1.get_global("b"), Value::Integer(1)));

    // A new VM (relaunching a game in the same process) must start with a
    // fresh PP table instead of inheriting the previous session's @set.
    let mut vm2 = Vm::new(compile("").expect("compile empty"));
    vm2.eval_source(
        "var a = 0;\n\
         @if (TJS_PP_VM_TEST)\n\
         a = 2;\n\
         @endif\n",
    )
    .expect("vm2 script");
    assert!(matches!(vm2.get_global("a"), Value::Integer(0)));
}

#[test]
fn this_proxy_call_falls_back_to_global_from_dictionary_context() {
    // Reference tTJSObjectProxy::FuncCall: a direct call of a bare identifier
    // first looks up the member on `this`; Dictionary::FuncCall reports
    // MEMBERNOTFOUND for missing members, so the call falls back to the
    // global object while keeping the context object as `this`.
    assert_eq!(
        eval_str(
            "function f(x) { return \"v\" + x; }\n\
             var ctx = %[id: 7];\n\
             var g = function () { return f(id); } incontextof ctx;\n\
             res = g();"
        ),
        "v7"
    );
    // A bare read still goes through Dictionary::PropGet, which yields void
    // for missing members and does not fall back to global.
    assert_eq!(
        eval_str(
            "function f() { return 1; }\n\
             var ctx = %[];\n\
             var g = function () { return typeof f; } incontextof ctx;\n\
             res = g();"
        ),
        "void"
    );
}

#[test]
fn class_without_own_constructor_resolves_base_class_name_member() {
    // Reference CreateNew calls FuncCall(0, ClassName, ...) on the class
    // context. A derived class with no constructor of its own has no
    // class-name member, so lookup continues into the base classes and can
    // find a base method whose name matches the derived class name
    // (e.g. `class BGM extends BGMORIGINAL` uses BGMORIGINAL's `BGM(owner)`).
    assert_eq!(
        eval_int(
            "class Base { var x = 0; function Derived(v) { x = v; } }\n\
             class Derived extends Base {}\n\
             var d = new Derived(42);\n\
             res = d.x;"
        ),
        42
    );
    // A constructor named after the base class is not a constructor of a
    // differently named derived class.
    assert_eq!(
        eval_int(
            "class Base2 { var x = 0; function Base2() { x = 1; } }\n\
             class Derived2 extends Base2 {}\n\
             var d = new Derived2();\n\
             res = d.x;"
        ),
        0
    );
}

#[test]
fn class_member_incontextof_binding_is_rebound_to_instance() {
    // Reference RegisterObjectMember copies non-static class members onto the
    // new instance and unconditionally calls ChangeClosureObjThis(instance),
    // overriding a prior `incontextof` binding on the class member (Mahoyo
    // overrides KAGWaveSoundBuffer methods with
    // `... incontextof global.KAGWaveSoundBuffer`).
    assert_eq!(
        eval_int(
            "class Buf { var v = 0; function Buf() {} function get() { return v; } }\n\
             Buf.get = function() { v = 7; return v; } incontextof Buf;\n\
             var inst = new Buf();\n\
             res = inst.get() + inst.v;"
        ),
        14
    );
}
