use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use krkr_core::filesystem::StorageManager;
use krkr_core::main::host::{host_handle, Host, HostHandle};
use krkr_core::main::plugin::{link_plugin, loaded_plugin_names};
use tjs2::{Value, Vm};

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
    let p = std::env::temp_dir().join(format!(
        "krkr_rs_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn new_vm(base: &Path) -> Vm {
    let storage = StorageManager::open(base).expect("open storage");
    let host = Host::new(storage, String::new(), true);
    let handle = HostHandle::new(host);
    let empty = tjs2::compile("").expect("compile empty");
    let mut vm = Vm::new(empty);
    vm.set_host(handle.clone());
    krkr_core::classes::install(&mut vm, handle).expect("install classes");
    vm.set_storage_hooks(tjs2::StorageHooks {
        read_bin: Box::new(|vm, name, mode| {
            krkr_core::main::plugin::storage_read_bin_vm(vm, name, mode)
        }),
        read_text: Box::new(|vm, name, mode| {
            krkr_core::main::plugin::storage_read_text_vm(vm, name, mode)
        }),
        write_bin: Box::new(|vm, name, data, mode| {
            krkr_core::main::plugin::storage_write_bin_vm(vm, name, data, mode)
        }),
        write_text: Box::new(|vm, name, text, mode| {
            krkr_core::main::plugin::storage_write_text_vm(vm, name, text, mode)
        }),
    });
    vm
}

fn ensure_plugins_registered() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| krkr_plugin::register_plugins());
}

fn run_script(vm: &mut Vm, src: &str) {
    if let Err(e) = vm.eval_source(src) {
        panic!("script failed: {}\n{}", e.message(), e.trace_string());
    }
}

fn link(vm: &mut Vm, name: &str) {
    ensure_plugins_registered();
    let linked = link_plugin(vm, name).unwrap_or_else(|e| panic!("link {}: {}", name, e.message()));
    assert!(linked, "plugin {} was not linked", name);
}

#[test]
fn all_new_plugins_link_cleanly() {
    ensure_plugins_registered();
    let base = temp_dir("link");
    let mut vm = new_vm(&base);
    let names = [
        "json.dll",
        "varfile.dll",
        "fstat.dll",
        "getSample.dll",
        "layerExAreaAverage.dll",
        "perspective.dll",
        "shrinkCopy.dll",
        "util_generic.dll",
        "getabout.dll",
        "addFont.dll",
        "dirlist.dll",
        "expat.dll",
        "fftgraph.dll",
        "gfxEffect.dll",
        "lzfs.dll",
        "xp3filter.dll",
        "KAGParserExb.dll",
        "kirikiroid2.dll",
        "layerStwCopy.dll",
    ];
    for name in names {
        link(&mut vm, name);
    }
    let loaded = loaded_plugin_names(&vm);
    for name in names {
        let lower = name.to_lowercase();
        assert!(loaded.contains(&lower), "missing loaded plugin {}", lower);
    }
    // Core layer extension methods attached by plugins.
    run_script(
        &mut vm,
        r#"
        if (Layer.stretchCopyAA === void) throw "stretchCopyAA missing";
        if (Layer.perspectiveCopy === void) throw "perspectiveCopy missing";
        if (Layer.shrinkCopy === void) throw "shrinkCopy missing";
        if (Layer.shrinkCopyFast === void) throw "shrinkCopyFast missing";
        if (Layer.stitchWrappedCopy === void) throw "stitchWrappedCopy missing";
        if (Digest.sha256 === void) throw "Digest.sha256 missing";
        if (System.getAboutString === void) throw "getAboutString missing";
        if (FILE_ATTRIBUTE_DIRECTORY != 16) throw "FILE_ATTRIBUTE_DIRECTORY";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn json_plugin_eval_json_and_writers() {
    ensure_plugins_registered();
    let base = temp_dir("json");
    let mut vm = new_vm(&base);
    link(&mut vm, "json.dll");

    run_script(
        &mut vm,
        r#"
        var r = Scripts.evalJSON("{\n  // line comment\n  'a': 1,\n  \"b\": [true, false, null, 'x',],\n  /* block */ \"c\": 12.5\n}");
        if (r.a != 1) throw "a";
        if (r.b.count != 4) throw "b.count=" + r.b.count;
        if (r.b[0] != 1 || r.b[1] != 0) throw "bools";
        if (r.b[2] !== void) throw "null";
        if (r.b[3] != "x") throw "b[3]=" + r.b[3];
        if (r.c != 12.5) throw "c";
        var esc = Scripts.evalJSON("\"a\\u0041\\n\\t\\x42\"");
        if (esc != "aA\n\tB") throw "esc=" + esc;
        global.__jsonStr = Scripts.toJSONString(%[ "b": [2, 3.5, "x\ny"], "a": 1 ]);
        "#,
    );
    let s = match vm.get_global("__jsonStr") {
        Value::String(s) => s.to_string(),
        other => panic!("toJSONString type {:?}", other),
    };
    assert_eq!(
        s,
        "{\r\n \"a\":1,\r\n \"b\":[\r\n  2,\r\n  3.5,\r\n  \"x\\ny\"\r\n ]\r\n}"
    );

    // saveJSON with utf8 flag and newline type 1; then evalJSONStorage.
    run_script(
        &mut vm,
        r#"
        var obj = %[ "name": "日本語", "n": 7, "arr": [1, 2] ];
        Scripts.saveJSON("utf8.json", obj, true, 1);
        Scripts.saveJSON("utf16.json", obj);
        var back = Scripts.evalJSONStorage("utf8.json", true);
        if (back.name != "日本語" || back.n != 7 || back.arr[1] != 2) throw "roundtrip";
        var back2 = Scripts.evalJSONStorage("utf8.json");
        if (back2.name != "日本語") throw "default utf8 read";
        "#,
    );
    let utf8_bytes = fs::read(base.join("utf8.json")).unwrap();
    assert!(std::str::from_utf8(&utf8_bytes).unwrap().starts_with("{\n \"arr\""));
    let utf16_bytes = fs::read(base.join("utf16.json")).unwrap();
    assert!(utf16_bytes.len() >= 4);
    assert_eq!(&utf16_bytes[..2], &[b'{', 0]);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn varfile_media_reads_and_writes_globals() {
    ensure_plugins_registered();
    let base = temp_dir("varfile");
    let mut vm = new_vm(&base);
    link(&mut vm, "varfile.dll");
    link(&mut vm, "json.dll");
    assert!(!vm.get_global("varfileLoaded").is_void());

    run_script(
        &mut vm,
        r#"
        global.__varJson = <% 7B 22 61 22 3A 31 2C 22 73 22 3A 22 6F 6B 22 7D %>;
        global.__varSub = new Dictionary();
        global.__varSub.data = <% 22 6F 6B 22 %>;
        if (Storages.isExistentStorage("var://./__varJson") != 1) throw "exists json";
        if (Storages.isExistentStorage("var://./__varSub/data") != 1) throw "exists nested";
        if (Storages.isExistentStorage("var://./__varSub/missing") != 0) throw "missing";
        if (Storages.getPlacedPath("var://./__varJson") != "var://./__varJson") throw "placed=" + Storages.getPlacedPath("var://./__varJson");
        var r = Scripts.evalJSONStorage("var://./__varJson");
        if (r.a != 1 || r.s != "ok") throw "var json";
        var r2 = Scripts.evalJSONStorage("var://./__varSub/data");
        if (r2 != "ok") throw "nested json=" + r2;
        var d = %[ "a": 5 ];
        Scripts.saveJSON("var://./__varOut", d, true);
        if (Storages.isExistentStorage("var://./__varOut") != 1) throw "write";
        var back = Scripts.evalJSONStorage("var://./__varOut", true);
        if (back.a != 5) throw "roundtrip var";
        var sd = %[ "k": 7, "s": "struct" ];
        var sd2 = %[];
        (Dictionary.saveStruct incontextof sd)("var://./__varStruct", "b");
        (Dictionary.loadStruct incontextof sd2)("var://./__varStruct", "b");
        if (sd2.k != 7 || sd2.s != "struct") throw "var saveStruct/loadStruct";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn fstat_plugin_filesystem_helpers() {
    ensure_plugins_registered();
    let base = temp_dir("fstat");
    fs::write(base.join("hello.txt"), b"hello").unwrap();
    fs::create_dir_all(base.join("sub")).unwrap();
    fs::write(base.join("sub/Inner.TXT"), b"abc").unwrap();
    let mut vm = new_vm(&base);
    link(&mut vm, "fstat.dll");

    run_script(
        &mut vm,
        r#"
        var f = Storages.fstat("hello.txt");
        if (f.size != 5) throw "size=" + f.size;
        if (typeof f.mtime != "Object") throw "mtime type";
        var lst = Storages.dirlist("sub/");
        if (lst.count != 1 || lst[0] != "inner.txt") throw "dirlist";
        var ex = Storages.dirlistEx("sub/");
        if (ex.count != 1 || ex[0].name != "inner.txt" || ex[0].size != 3) throw "dirlistEx";
        if ((ex[0].attrib & FILE_ATTRIBUTE_DIRECTORY) != 0) throw "attrib";
        if (Storages.getMD5HashString("hello.txt") != "5d41402abc4b2a76b9719d911017c592") throw "md5";
        if (Storages.getFileAttributes("hello.txt") == -1) throw "getFileAttributes";
        if (!Storages.createDirectory("newdir/")) throw "createDirectory";
        if (Storages.isExistentDirectory("newdir/") != 1) throw "isExistentDirectory";
        if (!Storages.copyFile("hello.txt", "newdir/copy.txt")) throw "copyFile";
        if (Storages.getMD5HashString("newdir/copy.txt") != "5d41402abc4b2a76b9719d911017c592") throw "copy md5";
        Storages.exportFile("hello.txt", "newdir/export.txt");
        if (Storages.fstat("newdir/export.txt").size != 5) throw "export";
        if (Storages.getDisplayName("newdir/export.txt") != "export.txt") throw "display name";
        if (!Storages.removeDirectory("newdir/")) throw "removeDirectory";
        if (Storages.isExistentDirectory("newdir/") != 0) throw "removed";
        Storages.clearStorageCaches();
        var tmp = Storages.getTemporaryName();
        if (tmp.length == 0) throw "temp name";
        var tree = Storages.dirtree("sub", true);
        if (tree.length != 0) throw "dirtree dironly";
        var tree2 = Storages.dirtree("sub", false);
        if (tree2.length != 1 || tree2[0] != "Inner.TXT") throw "dirtree=" + tree2[0];
        var ts = Storages.getLastModifiedFileTime("hello.txt");
        if (ts <= 0) throw "last modified";
        var tf = new TemporaryFiles();
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn kagparserexb_amacro_multiline_and_state() {
    ensure_plugins_registered();
    let base = temp_dir("kagparser_exb");
    let scenario = concat!(
        "@amacro name=col target=textcolor\n",
        "@ch text=\"hi\" col=&0x123456\n",
        "@ch text=\"foo\" \\\n",
        "color=red\n",
    );
    fs::write(base.join("scenario.ks"), scenario.as_bytes()).unwrap();
    let mut vm = new_vm(&base);
    link(&mut vm, "KAGParserExb.dll");

    run_script(
        &mut vm,
        r#"
        var p = new KAGParser();
        if (!p.multiLineTagEnabled) throw "default multiline";
        p.loadScenario("scenario.ks");
        var t1 = p.getNextTag();
        if (t1.tagname != "ch") throw "tagname=" + t1.tagname;
        if (t1.text != "hi") throw "text=" + t1.text;
        if (t1.textcolor != 0x123456) throw "mapped=" + t1.textcolor;
        if (p.attribNameMacros.col != "textcolor") throw "amacro dict";
        var t2 = p.getNextTag();
        if (t2.text != "foo" || t2.color != "red") throw "multiline=" + t2.text + "," + t2.color;
        var saved = p.store();
        if (saved.attribNameMacros.col != "textcolor") throw "store";
        var p2 = new KAGParser();
        if (p2.attribNameMacros.col !== void) throw "fresh exb";
        p2.restore(saved);
        if (p2.attribNameMacros.col != "textcolor") throw "restore";
        var p3 = new KAGParser();
        p3.assign(p);
        if (p3.attribNameMacros.col != "textcolor") throw "assign";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn lzfs_media_unwraps_lz4_frames() {
    ensure_plugins_registered();
    let base = temp_dir("lzfs");
    // LZ4 frame header + one uncompressed block containing {"src":"lzfs"}.
    let payload = br#"{"src":"lzfs"}"#;
    let mut frame = Vec::new();
    frame.extend_from_slice(&[0x04, 0x22, 0x4D, 0x18]);
    frame.push(0x60); // version 1, independent blocks
    frame.push(0x40); // 64 KiB block size
    frame.push(0x00); // header checksum placeholder
    frame.extend_from_slice(&(0x8000_0000u32 | payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&0u32.to_le_bytes());
    fs::write(base.join("packed.psb"), &frame).unwrap();
    let mut vm = new_vm(&base);
    link(&mut vm, "lzfs.dll");
    link(&mut vm, "json.dll");
    run_script(
        &mut vm,
        r#"
        if (Storages.isExistentStorage("lzfs://./packed.psb") != 1) throw "lzfs exists";
        var r = Scripts.evalJSONStorage("lzfs://./packed.psb");
        if (r.src != "lzfs") throw "lzfs content";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn audio_decoders_are_built_into_engine() {
    ensure_plugins_registered();
    let base = temp_dir("audio_plugin");
    let vm = new_vm(&base);

    // Core RIFF WAV decoder (8-bit mono).
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + 2).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&2u32.to_le_bytes());
    wav.extend_from_slice(&[0x80, 0xFF]);
    let h = host_handle(&vm).unwrap();
    let pcm = h
        .borrow()
        .storage
        .decode_audio_i16(&wav, ".wav")
        .expect("wav recognized")
        .expect("wav decoded");
    assert_eq!(pcm.sample_rate, 8000);
    assert_eq!(pcm.channels, 1);
    assert_eq!(pcm.samples, vec![0, 32512]);
    // Non-.wav extension bypasses decode_riff_wave and exercises Symphonia.
    let pcm = krkr_core::media::audio::decode_builtin_audio(&wav, ".bin")
        .expect("symphonia recognized")
        .expect("symphonia decoded");
    assert_eq!(pcm.samples, vec![0, 32512]);

    // Minimal TCWF stream: 1 channel, 2 samples per block, 32-byte header-only block.
    let mut tcwf = Vec::new();
    tcwf.extend_from_slice(b"TCWF0\x1a");
    tcwf.push(1);
    tcwf.push(0);
    tcwf.extend_from_slice(&8000i32.to_le_bytes());
    tcwf.extend_from_slice(&1i32.to_le_bytes());
    tcwf.extend_from_slice(&32i32.to_le_bytes());
    tcwf.extend_from_slice(&2i32.to_le_bytes());
    let mut block = [0u8; 32];
    block[0..2].copy_from_slice(&100i16.to_le_bytes());
    block[2..4].copy_from_slice(&(-200i16).to_le_bytes());
    block[4..6].copy_from_slice(&16i16.to_le_bytes());
    tcwf.extend_from_slice(&block);
    let pcm = h
        .borrow()
        .storage
        .decode_audio_i16(&tcwf, ".cwf")
        .expect("tcwf recognized")
        .expect("tcwf decoded");
    assert_eq!(pcm.sample_rate, 8000);
    assert_eq!(pcm.channels, 1);
    assert_eq!(pcm.samples, vec![100, -200]);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn layer_ext_plugins_smoke() {
    ensure_plugins_registered();
    let base = temp_dir("layerext");
    let mut vm = new_vm(&base);
    link(&mut vm, "layerExAreaAverage.dll");
    link(&mut vm, "perspective.dll");
    link(&mut vm, "shrinkCopy.dll");
    run_script(
        &mut vm,
        r#"
        var dst = new Layer(void, void);
        dst.setImageSize(8, 8);
        var src = new Layer(void, void);
        src.setImageSize(4, 4);
        src.fillRect(0, 0, 4, 4, 0xff00ff00);
        dst.stretchCopyAA(0, 0, 4, 4, src, 0, 0, 4, 4);
        dst.shrinkCopy(4, 0, 4, 4, src, 0, 0, 4, 4);
        dst.perspectiveCopy(src, 0, 0, 3, 3, 0, 0, 7, 0, 0, 7, 7, 7);
        var dst2 = new Layer(void, void);
        dst2.setImageSize(8, 8);
        dst2.shrinkCopyFast(src, 2);
        if (dst2.imageWidth != 2 || dst2.imageHeight != 2) throw "shrinkCopyFast size";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn kirikiroid2_archives_zip_tar() {
    ensure_plugins_registered();
    let base = temp_dir("kirikiroid2");

    // ZIP archive
    {
        let file = fs::File::create(base.join("pack.zip")).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("zip_entry.json", opts).unwrap();
        zw.write_all(br#"{"src":"zip"}"#).unwrap();
        zw.finish().unwrap();
    }
    // TAR archive
    {
        let file = fs::File::create(base.join("pack.tar")).unwrap();
        let mut tb = tar::Builder::new(file);
        let content = br#"{"src":"tar"}"#;
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tb.append_data(&mut h, "tar_entry.json", &content[..]).unwrap();
        tb.finish().unwrap();
    }
    let mut vm = new_vm(&base);
    link(&mut vm, "kirikiroid2.dll");
    link(&mut vm, "json.dll");

    run_script(
        &mut vm,
        r#"
        Storages.addAutoPath("pack.zip>");
        Storages.addAutoPath("pack.tar>");
        var z = Scripts.evalJSONStorage("zip_entry.json");
        if (z.src != "zip") throw "zip";
        var t = Scripts.evalJSONStorage("tar_entry.json");
        if (t.src != "tar") throw "tar";
        "#,
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn textrender_base_renders_with_reentrant_callbacks() {
    ensure_plugins_registered();
    let base = temp_dir("textrender");
    let mut vm = new_vm(&base);
    link(&mut vm, "textrender.dll");
    run_script(
        &mut vm,
        r#"
        var tr = new TextRenderBase();
        tr.setRenderSize(400, 200);
        var calls = 0;
        var seen_count = -1;
        tr.onGetTextWidth = function(text, size) {
            calls++;
            seen_count = tr.renderCount;
            return 10;
        };
        tr.render("abc", 0, 0);
        if (tr.renderCount != 3) throw "count=" + tr.renderCount;
        if (calls < 3) throw "callback calls=" + calls;
        if (seen_count != 2) throw "reentrant getter=" + seen_count;
        tr.render("de", 0, 0);
        if (tr.renderCount != 5) throw "appended count=" + tr.renderCount;
        tr.clear();
        if (tr.renderCount != 0) throw "clear count=" + tr.renderCount;
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn layer_focus_events_pass_null_for_missing_layer() {
    ensure_plugins_registered();
    let base = temp_dir("focus");
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        var w = new Window();
        w.setSize(200, 200);
        var root = new Layer(w, null);
        root.focusable = true;
        var seen_null = 0;
        var seen_void = 0;
        root.onBeforeFocus = function(layer, blurred, direction) {
            if (blurred === null) seen_null++;
            if (blurred === void) seen_void++;
            return layer;
        };
        root.focus();
        if (seen_null != 1 || seen_void != 0) throw "blurred=" + seen_null + "/" + seen_void;
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn invalidation_moves_focus_off_removed_layer() {
    ensure_plugins_registered();
    let base = temp_dir("focus_invalidate");
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        var w = new Window();
        w.setSize(200, 200);
        var root = new Layer(w, null);
        var a = new Layer(w, root);
        var b = new Layer(w, root);
        a.visible = true;
        b.visible = true;
        a.focusable = true;
        b.focusable = true;
        var log = "";
        a.onFocus = function() { log += "aF"; };
        a.onBlur = function() { log += "aB"; };
        b.onBeforeFocus = function(layer, blurred, direction) {
            log += "bB" + (blurred === a ? "1" : "0");
            return layer;
        };
        b.onFocus = function() { log += "bF"; };
        a.focus();
        if (w.focusedLayer !== a) throw "initial focus failed";
        invalidate a;
        if (w.focusedLayer !== b) throw "focus was not moved to next layer";
        if (log != "aFbB1bF") throw "log=" + log;
        w.focusedLayer = null;
        if (w.focusedLayer !== null) throw "clear focus failed";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn window_content_canvas_follows_primary_layer_size() {
    ensure_plugins_registered();
    let base = temp_dir("primarysize");
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        var w = new Window();
        w.setSize(1440, 810);
        var p = new Layer(w, null);
        p.width = 1920;
        p.height = 1080;
        "#,
    );
    let (w, h, _) = krkr_core::classes::layer_core::render_active_window_frame(&mut vm);
    assert_eq!((w, h), (1920, 1080));
    let _ = fs::remove_dir_all(&base);
}

fn write_test_wav(base: &Path) {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + 2).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&2u32.to_le_bytes());
    wav.extend_from_slice(&[0x80, 0xFF]);
    fs::write(base.join("test.wav"), wav).unwrap();
}

#[test]
fn wave_sound_buffer_invalidate_stops_voice_and_clears_state() {
    let base = temp_dir("audio_lifecycle");
    write_test_wav(&base);
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        var b = new WaveSoundBuffer(%[]);
        b.open("test.wav");
        b.looping = true;
        b.play();
        if (b.status != "play") throw "status=" + b.status;
        global.bufId = b;
        "#,
    );
    let h = host_handle(&vm).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 1, "voice should be playing");
    assert_eq!(h.borrow().sound_buffers.len(), 1);

    // Re-opening stops and clears the current playback before loading.
    run_script(
        &mut vm,
        r#"
        b.open("test.wav");
        if (b.status != "stop") throw "after open status=" + b.status;
        b.play();
        invalidate b;
        "#,
    );
    assert_eq!(h.borrow().audio.voice_count(), 0, "invalidate must stop voice");
    assert!(
        h.borrow().sound_buffers.is_empty(),
        "invalidated buffer must leave poll list"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn wave_sound_buffer_gc_finalizes_playing_voice() {
    let base = temp_dir("audio_gc");
    write_test_wav(&base);
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        (function() {
            var b = new WaveSoundBuffer(%[]);
            b.open("test.wav");
            b.looping = true;
            b.play();
        })();
        "#,
    );
    let h = host_handle(&vm).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 1);
    let mut roots = Vec::new();
    h.borrow_mut().collect_gc_roots(&vm, &mut roots);
    let freed = vm.collect_garbage(&roots);
    assert!(freed > 0, "unreachable WaveSoundBuffer should be collected");
    assert_eq!(h.borrow().audio.voice_count(), 0, "GC must stop voice");
    assert!(h.borrow().sound_buffers.is_empty());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn wave_sound_buffer_natural_end_without_device_stops_and_removes_voice() {
    let base = temp_dir("audio_end");
    write_test_wav(&base);
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        global.b = new WaveSoundBuffer(%[]);
        global.b.open("test.wav");
        global.b.play();
        "#,
    );
    let h = host_handle(&vm).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 1);
    h.borrow_mut().audio.advance_silent(1.0);
    let now = h.borrow().tick_ms();
    krkr_core::classes::audio::poll_audio(&mut vm, now).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 0, "finished voice must be removed");
    let id = match vm.get_global("b") {
        Value::Object(id) => id,
        other => panic!("expected buffer object, got {:?}", other),
    };
    let st = vm
        .native_state::<krkr_core::classes::audio::WaveSoundBufferState>(id)
        .unwrap();
    assert_eq!(st.status, "stop");
    assert!(st.voice_id.is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn wave_sound_buffer_fade_completes_after_natural_end() {
    let base = temp_dir("audio_fade_end");
    write_test_wav(&base);
    let mut vm = new_vm(&base);
    run_script(
        &mut vm,
        r#"
        global.fadeDone = 0;
        global.b = new WaveSoundBuffer(%[]);
        global.b.onFadeCompleted = function() { global.fadeDone = 1; };
        global.b.open("test.wav");
        global.b.play();
        global.b.fade(0, 60);
        "#,
    );
    let h = host_handle(&vm).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 1);
    h.borrow_mut().audio.advance_silent(1.0);
    std::thread::sleep(std::time::Duration::from_millis(80));
    let now = h.borrow().tick_ms();
    krkr_core::classes::audio::poll_audio(&mut vm, now).unwrap();
    assert_eq!(h.borrow().audio.voice_count(), 0);
    assert!(matches!(vm.get_global("fadeDone"), Value::Integer(1)));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn layerexdraw_layer_state_is_per_vm() {
    let base = temp_dir("layerex_state");
    let mut vm1 = new_vm(&base);
    link(&mut vm1, "layerExDraw.dll");
    run_script(
        &mut vm1,
        r#"
        global.l = new Layer(void, void);
        if (global.l.smoothingMode != 4) throw "default1";
        global.l.smoothingMode = 2;
        if (global.l.smoothingMode != 2) throw "set1";
        if (global.l.updateWhenDraw != 1) throw "default update";
        global.l.updateWhenDraw = 0;
        if (global.l.updateWhenDraw != 0) throw "set update";
        "#,
    );
    let mut vm2 = new_vm(&base);
    link(&mut vm2, "layerExDraw.dll");
    run_script(
        &mut vm2,
        r#"
        var l = new Layer(void, void);
        if (l.smoothingMode != 4) throw "default2=" + l.smoothingMode;
        l.smoothingMode = 1;
        if (l.smoothingMode != 1) throw "set2";
        "#,
    );
    run_script(
        &mut vm1,
        r#"
        if (global.l.smoothingMode != 2) throw "cross1=" + global.l.smoothingMode;
        if (global.l.updateWhenDraw != 0) throw "cross2";
        "#,
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn layer_stw_copy_stitches_wrapped_rects() {
    ensure_plugins_registered();
    let base = temp_dir("stwcopy");
    let mut vm = new_vm(&base);
    link(&mut vm, "layerStwCopy.dll");
    run_script(
        &mut vm,
        r#"
        var w = new Window();
        w.setSize(8, 8);
        var src = new Layer(w, null);
        src.setImageSize(4, 4);
        src.type = 1;
        src.fillRect(0, 0, 2, 4, 0xffff0000);
        src.fillRect(2, 0, 2, 4, 0xff00ff00);
        var dst = new Layer(w, null);
        dst.setImageSize(8, 8);
        dst.type = 1;
        dst.fillRect(0, 0, 8, 8, 0xff0000ff);
        dst.stitchWrappedCopy(0, 0, 8, 8, src, 1, 0, 4, 4, [0, 1]);
        "#,
    );
    let handle = host_handle(&vm).unwrap();
    let ids = handle.borrow().layers.clone();
    assert!(ids.len() >= 2, "expected two layers, got {}", ids.len());
    let dst_px = vm
        .native_state::<krkr_core::classes::layer_core::LayerState>(ids[1])
        .unwrap()
        .pixels
        .clone();
    for y in 0..8usize {
        let shift = y % 2;
        for x in 0..8usize {
            let sx = (x + shift) % 3;
            let expect: [u8; 4] = if sx == 0 { [255, 0, 0, 255] } else { [0, 255, 0, 255] };
            let o = (y * 8 + x) * 4;
            assert_eq!(&dst_px[o..o + 4], &expect, "pixel ({},{})", x, y);
        }
    }
    let _ = fs::remove_dir_all(&base);
}
