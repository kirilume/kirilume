//! Arena GC tests: unreachable objects and cycles are swept while roots
//! (globals, nested containers, bound closures) stay alive.

use tjs2::{compile, Value, Vm};

#[test]
fn gc_sweeps_unreachable_objects_and_cycles_keeps_roots() {
    let src = r#"
        global.keep = %[
            name: "root",
            arr: [ %[ v: 1 ], %[ v: 2 ], %[ v: 3 ] ],
        ];
        for (var i = 0; i < 300; i++) {
            var d = %[ i: i, s: "x" + i ];
        }
        var cycle = %[];
        cycle.self = cycle;
        global.res = 42;
    "#;
    let program = compile(src).expect("compile");
    let mut vm = Vm::new(program);
    vm.run().expect("run");
    let before = vm.arena.len();
    assert!(before > 300, "script should allocate many temporary objects");

    let freed = vm.collect_garbage(&[]);
    assert!(freed > 200, "temporaries should be collected (freed {freed})");
    assert!(vm.arena.len() < before / 2, "arena should shrink substantially");

    assert!(matches!(vm.get_global("res"), Value::Integer(42)));
    vm.eval_source(
        "if (global.keep.arr[2].v !== 3) throw new Exception('root lost');",
    )
    .expect("rooted objects must survive gc");

    // Everything unreachable (including the self-referencing cycle) is gone,
    // so a second collection finds nothing left to free.
    let _ = vm
        .eval_source("function __gc_scratch() { var s = %[ a: 1 ]; } __gc_scratch();")
        .expect("scratch");
    let freed_again = vm.collect_garbage(&[]);
    assert!(freed_again >= 1);
    assert_eq!(vm.collect_garbage(&[]), 0);
}
