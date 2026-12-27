use krkr_core::classes::bitmap::BitmapState;
use krkr_core::filesystem::StorageManager;
use krkr_core::main::host::HostHandle;
use krkr_core::main::plugin::{
    find_transition_provider, link_plugin, TransitionFrame, TransitionRequest, TransitionSetup,
};
use krkr_core::main::Host;
use tjs2::{Value, Vm};

fn test_vm() -> Vm {
    let storage = StorageManager::open(&std::env::temp_dir()).expect("temp storage");
    let host = Host::new(storage, String::new(), true);
    let handle = HostHandle::new(host);
    let empty = tjs2::compile("").expect("compile");
    let mut vm = Vm::new(empty);
    vm.set_host(handle.clone());
    krkr_core::classes::install(&mut vm, handle).expect("install classes");
    krkr_plugin::register_plugins();
    assert!(link_plugin(&mut vm, "extrans.dll").unwrap());
    assert!(link_plugin(&mut vm, "extNagano.dll").unwrap());
    vm
}

fn options(vm: &mut Vm, fields: &str) -> Value {
    vm.eval_expression_with_this(&format!("%[ {} ]", fields), None)
        .unwrap_or_else(|e| panic!("options eval failed: {}", e.message()))
}

fn solid(w: usize, h: usize, rgba: [u8; 4]) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * 4);
    for _ in 0..w * h {
        v.extend_from_slice(&rgba);
    }
    v
}

fn px(buf: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
    let o = (y * w + x) * 4;
    [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
}

fn start(
    vm: &mut Vm,
    name: &str,
    opts: &Value,
    w: usize,
    h: usize,
    layer_type: i64,
) -> TransitionSetup {
    let provider =
        find_transition_provider(vm, name).unwrap_or_else(|| panic!("no provider {name}"));
    let req = TransitionRequest {
        options: opts,
        layer_type,
        width: w as i64,
        height: h as i64,
        src_width: w as i64,
        src_height: h as i64,
    };
    provider
        .start_transition(vm, &req)
        .unwrap_or_else(|e| panic!("start {name} failed: {}", e.message()))
}

fn step(
    setup: &mut TransitionSetup,
    w: usize,
    h: usize,
    layer_type: i64,
    src1: &[u8],
    src2: &[u8],
    elapsed: i64,
) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let phase = ((elapsed * setup.phase_max) / setup.time_ms.max(1)).min(setup.phase_max);
    let mut frame = TransitionFrame {
        elapsed_ms: elapsed,
        time_ms: setup.time_ms,
        phase,
        phase_max: setup.phase_max,
        layer_type,
        width: w,
        height: h,
        src1,
        src1_w: w,
        src1_h: h,
        src2,
        src2_w: w,
        src2_h: h,
        out: &mut out,
    };
    setup.handler.process(&mut frame);
    out
}

#[test]
fn extrans_all_providers_smoke() {
    let mut vm = test_vm();
    let w = 32;
    let h = 16;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 255]);
    let cases = [
        ("wave", "time: 100, maxh: 8, maxomega: 0.2, bgcolor1: 0xff112233, bgcolor2: 0xff445566, wavetype: 0"),
        ("mosaic", "time: 100, maxsize: 10"),
        ("turn", "time: 100, bgcolor: 0xff112233"),
        ("rotatezoom", "time: 100, factor: 0.5"),
        ("rotatevanish", "time: 100"),
        ("rotateswap", "time: 100, twist: 1"),
        ("ripple", "time: 100, centerx: 16, centery: 8, maxdrift: 8"),
    ];
    for (name, fields) in cases {
        let opts = options(&mut vm, fields);
        let mut setup = start(&mut vm, name, &opts, w, h, 2);
        for elapsed in [0, 10, 25, 50, 75, 99, 100] {
            let out = step(&mut setup, w, h, 2, &src1, &src2, elapsed);
            assert_eq!(out.len(), w * h * 4, "{name} elapsed {elapsed}");
        }
    }
}

#[test]
fn extrans_wave_endpoint_and_bg_fill() {
    let mut vm = test_vm();
    let w = 16;
    let h = 4;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 255]);
    let opts = options(
        &mut vm,
        "time: 100, maxh: 4, maxomega: 0.25, bgcolor1: 0xff112233, bgcolor2: 0xff445566, wavetype: 0",
    );
    let mut setup = start(&mut vm, "wave", &opts, w, h, 2);
    let out0 = step(&mut setup, w, h, 2, &src1, &src2, 0);
    assert_eq!(px(&out0, w, 0, 0), [10, 20, 30, 255]);
    let out_mid = step(&mut setup, w, h, 2, &src1, &src2, 50);
    // Some part of the row must remain blended between src1 and src2.
    assert_ne!(out_mid, out0);
}

#[test]
fn scanline_matches_reference_pixels() {
    let mut vm = test_vm();
    let w = 4;
    let h = 4;
    let src1 = solid(w, h, [10, 10, 10, 255]);
    let src2 = solid(w, h, [200, 200, 200, 255]);
    let opts = options(&mut vm, "time: 100");
    let mut setup = start(&mut vm, "scanline", &opts, w, h, 1);
    let out = step(&mut setup, w, h, 1, &src1, &src2, 50);
    assert_eq!(px(&out, w, 0, 0)[0], 200);
    assert_eq!(px(&out, w, 1, 0)[0], 200);
    assert_eq!(px(&out, w, 2, 0)[0], 10);
    assert_eq!(px(&out, w, 3, 0)[0], 10);
    assert_eq!(px(&out, w, 0, 1)[0], 10);
    assert_eq!(px(&out, w, 1, 1)[0], 10);
    assert_eq!(px(&out, w, 2, 1)[0], 200);
    assert_eq!(px(&out, w, 3, 1)[0], 200);
}

#[test]
fn rgbfade_matches_reference_pixels() {
    let mut vm = test_vm();
    let w = 4;
    let h = 2;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 200]);
    let opts = options(&mut vm, "time: 100, delayR: 0, delayG: 0, delayB: 0, delayA: 0");
    let mut setup = start(&mut vm, "rgbfade", &opts, w, h, 1);
    let out = step(&mut setup, w, h, 1, &src1, &src2, 50);
    // opa = 50*255/100 = 127
    // R: 10 + ((200-10)*127 >> 8) = 10 + 94 = 104
    // G: 20 + ((100-20)*127 >> 8) = 20 + 39 = 59
    // B: 30 + ((50-30)*127 >> 8) = 30 + 9 = 39
    // A: 255 + ((200-255)*127 >> 8) = 255 + (-28) = 227
    assert_eq!(px(&out, w, 0, 0), [104, 59, 39, 227]);
}

#[test]
fn zoom_rgbfade_endpoints() {
    let mut vm = test_vm();
    let w = 8;
    let h = 4;
    let src1 = solid(w, h, [11, 22, 33, 255]);
    let src2 = solid(w, h, [111, 122, 133, 255]);
    let opts = options(&mut vm, "time: 100, zoom1: 100, zoom2: 200");
    let mut setup = start(&mut vm, "zoomfade", &opts, w, h, 1);
    let out0 = step(&mut setup, w, h, 1, &src1, &src2, 0);
    // At phase 0, Blend(s1, s2, 0) is exactly src1.
    assert_eq!(px(&out0, w, 0, 0), [11, 22, 33, 255]);
}

#[test]
fn blurfade_endpoints_and_mid_smoke() {
    let mut vm = test_vm();
    let w = 16;
    let h = 16;
    let src1 = solid(w, h, [20, 40, 60, 255]);
    let src2 = solid(w, h, [200, 180, 160, 255]);
    let opts = options(&mut vm, "time: 100, blur1: 3, blur2: 4, exponent: 1.0");
    let mut setup = start(&mut vm, "blurfade", &opts, w, h, 1);
    let out0 = step(&mut setup, w, h, 1, &src1, &src2, 0);
    assert_eq!(px(&out0, w, 0, 0), [20, 40, 60, 255]);
    let out_end = step(&mut setup, w, h, 1, &src1, &src2, 100);
    assert_eq!(px(&out_end, w, 0, 0), [200, 180, 160, 255]);
    let mut setup_b = start(&mut vm, "blurfade", &opts, w, h, 1);
    let out_mid = step(&mut setup_b, w, h, 1, &src1, &src2, 50);
    // Uniform source and blur still yields the same uniform blend.
    // alpha = floor(0.5*255 + 0.5) = 128 -> R = 20 + ((200-20)*128>>8) = 110
    assert_eq!(px(&out_mid, w, 8, 8), [110, 110, 110, 255]);
}

#[test]
fn flutter_first_frame_and_book_endpoints() {
    let mut vm = test_vm();
    let w = 8;
    let h = 6;
    let src1 = solid(w, h, [11, 22, 33, 255]);
    let src2 = solid(w, h, [111, 122, 133, 255]);
    let opts = options(&mut vm, "time: 100, slip: 2, back: 0");
    let mut setup = start(&mut vm, "flutter", &opts, w, h, 1);
    let out0 = step(&mut setup, w, h, 1, &src1, &src2, 0);
    assert_eq!(px(&out0, w, 0, 0), [11, 22, 33, 255]);
    let _ = step(&mut setup, w, h, 1, &src1, &src2, 16);
    let _ = step(&mut setup, w, h, 1, &src1, &src2, 32);

    let bopts = options(&mut vm, "time: 100, dir: 0");
    let mut bsetup = start(&mut vm, "book", &bopts, w, h, 1);
    let bout0 = step(&mut bsetup, w, h, 1, &src1, &src2, 0);
    assert_eq!(px(&bout0, w, 0, 0), [11, 22, 33, 255]);
    let bout_mid = step(&mut bsetup, w, h, 1, &src1, &src2, 50);
    assert_eq!(bout_mid.len(), w * h * 4);
    let bout_end = step(&mut bsetup, w, h, 1, &src1, &src2, 100);
    assert_eq!(px(&bout_end, w, 0, 0), [111, 122, 133, 255]);
}

#[test]
fn spin_endpoints_and_spin_smoke() {
    let mut vm = test_vm();
    let w = 8;
    let h = 4;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [100, 110, 120, 255]);
    let opts = options(&mut vm, "time: 100, type1: 0, type2: 1");
    let mut setup = start(&mut vm, "spin", &opts, w, h, 1);
    let out_end = step(&mut setup, w, h, 1, &src1, &src2, 100);
    assert_eq!(px(&out_end, w, 0, 0), [100, 110, 120, 255]);
    let mut setup2 = start(&mut vm, "spin", &opts, w, h, 1);
    let out_mid = step(&mut setup2, w, h, 1, &src1, &src2, 50);
    assert_eq!(out_mid.len(), w * h * 4);
}

#[test]
fn morphing_reads_array_options_and_blends() {
    let mut vm = test_vm();
    let w = 4;
    let h = 4;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 255]);
    let opts = options(
        &mut vm,
        "time: 100, before: [0,0, 3,0, 0,3], after: [0,0, 3,0, 0,3]",
    );
    let mut setup = start(&mut vm, "morphing", &opts, w, h, 1);
    let out = step(&mut setup, w, h, 1, &src1, &src2, 50);
    // Blend with opa = 50*255/100 = 127, uniform in every triangle/gap.
    assert_eq!(px(&out, w, 0, 0), [104, 59, 39, 255]);
    assert_eq!(px(&out, w, 3, 3), [104, 59, 39, 255]);
}

fn install_rule_bitmap(vm: &mut Vm, w: usize, h: usize, rgba: [u8; 4]) -> Value {
    vm.eval_source(&format!(
        "global.__rule = new Bitmap({}, {}, 32);",
        w, h
    ))
    .expect("create bitmap");
    let rule = vm.get_global("__rule");
    let Value::Object(id) = rule else {
        panic!("bitmap object expected");
    };
    {
        let bs = vm.native_state_mut::<BitmapState>(id).expect("bitmap state");
        if bs.pixels.len() < w * h * 4 {
            bs.pixels.resize(w * h * 4, 0);
        }
        for chunk in bs.pixels.chunks_exact_mut(4).take(w * h) {
            chunk.copy_from_slice(&rgba);
        }
    }
    rule
}

#[test]
fn imagewipe_bitmap_rule_matches_reference() {
    let mut vm = test_vm();
    let w = 4;
    let h = 4;
    let rule = install_rule_bitmap(&mut vm, w, h, [255, 255, 255, 255]);
    let opts = options(
        &mut vm,
        "time: 100, dir: 0, rule: global.__rule",
    );
    let _ = rule;
    let src1 = solid(w, h, [1, 2, 3, 255]);
    let src2 = solid(w, h, [0, 0, 0, 255]);
    let mut setup = start(&mut vm, "imagewipe", &opts, w, h, 1);
    let out = step(&mut setup, w, h, 1, &src1, &src2, 50);
    // threshold = (4+4)*50/100 - 4 = 0; edge = 3 (last column with alpha>0xf0).
    // Columns 0..2: Blend(src2, white rule, 255) -> ~254; column 3: src1.
    assert_eq!(px(&out, w, 0, 0), [254, 254, 254, 255]);
    assert_eq!(px(&out, w, 2, 0), [254, 254, 254, 255]);
    assert_eq!(px(&out, w, 3, 0), [1, 2, 3, 255]);
}

#[test]
fn universal3d_bitmap_rule_smoke() {
    let mut vm = test_vm();
    let w = 4;
    let h = 4;
    let _ = install_rule_bitmap(&mut vm, w, h, [0, 0, 0, 255]);
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 255]);
    for kind in ["", ", type: \"HSB\""] {
        let opts = options(
            &mut vm,
            &format!("time: 100, rule: global.__rule, speed1: 1, s2: 2{}", kind),
        );
        let mut setup = start(&mut vm, "3duniversal", &opts, w, h, 1);
        for elapsed in [0, 25, 50, 75, 100] {
            let out = step(&mut setup, w, h, 1, &src1, &src2, elapsed);
            assert_eq!(out.len(), w * h * 4);
        }
    }
    // At elapsed 0 with a black rule and static sources, Src2Static copies
    // src2 as the background with zero movement/opacity.
    let opts = options(&mut vm, "time: 100, rule: global.__rule");
    let mut setup = start(&mut vm, "3duniversal", &opts, w, h, 1);
    let out = step(&mut setup, w, h, 1, &src1, &src2, 0);
    assert_eq!(px(&out, w, 0, 0), [200, 100, 50, 255]);
}

#[test]
fn extnagano_all_providers_smoke() {
    let mut vm = test_vm();
    let w = 16;
    let h = 12;
    let src1 = solid(w, h, [10, 20, 30, 255]);
    let src2 = solid(w, h, [200, 100, 50, 255]);
    let cases = [
        ("blurfade", "time: 100, blur1: 2"),
        ("scanline", "time: 100"),
        ("zoomfade", "time: 100"),
        ("rgbfade", "time: 100"),
        ("spin", "time: 100"),
        ("flutter", "time: 100"),
        ("book", "time: 100, dir: 1"),
        ("honeyturn", "time: 100, size: 4, twist: 1, order: 5, dir: 4"),
        ("morphing", "time: 100"),
        ("multiripple", "time: 100, count: 2, wavecount: 2, rwidth: 8, delaylast: 1.0"),
    ];
    for (name, fields) in cases {
        let opts = options(&mut vm, fields);
        let mut setup = start(&mut vm, name, &opts, w, h, 1);
        for elapsed in [0, 20, 50, 80, 100] {
            let out = step(&mut setup, w, h, 1, &src1, &src2, elapsed);
            assert_eq!(out.len(), w * h * 4, "{name} elapsed {elapsed}");
        }
    }
}

#[test]
fn extnagano_rule_required_errors() {
    let mut vm = test_vm();
    let opts = options(&mut vm, "time: 100");
    for name in ["3duniversal", "imagewipe"] {
        let provider = find_transition_provider(&vm, name).unwrap();
        let req = TransitionRequest {
            options: &opts,
            layer_type: 1,
            width: 4,
            height: 4,
            src_width: 4,
            src_height: 4,
        };
        assert!(provider.start_transition(&mut vm, &req).is_err(), "{name}");
    }
}
