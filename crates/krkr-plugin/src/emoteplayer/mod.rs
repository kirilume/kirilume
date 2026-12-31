//! Rust port of the original internal `emoteplayer.dll` / `motionplayer.dll`
//! plugins (`plugins/emoteplayer/*`, `plugins/motionPlayer.cpp`).
//!
//! Registers the `Motion` class namespace (`ResourceManager`, `EmotePlayer`,
//! `Player`, `SeparateLayerAdaptor`, `D3DAdaptor`). The shared E-mote runtime,
//! PSB reader, physics and geometry live in the `emote` crate; this
//! module mirrors the TJS-facing semantics of `emoteplayerclass.cpp`.

mod emote_gpu;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Mutex;

use krkr_core::classes::layer_core::LayerState;
use krkr_core::main::host::{arg_bool, arg_f64, arg_i64, arg_str, host_handle};
use krkr_core::main::{PluginContext, PluginDef};
use krkr_core::render::mesh::{self, MeshParams, MeshTarget, MeshTexture, MeshVertex};
use emote::file::{EmoteBustRule, EmoteChainRule, EmoteChainSegment, EmoteFile};
use emote::geometry::{EmoteRenderMethod, EmoteVertex};
use emote::math::{
    emote_degrees, emote_ortho, emote_radians, emote_scale, EmoteTween, Matrix4,
    Vector3, Vector4,
};
use emote::physics::{
    emote_reset_physics_from_file, emote_to_bust_control, emote_to_uni_control, BustControl,
    UniControl,
};
use emote::psb::{Kind, PsbCipher, PsbReader};
use emote::runtime::{
    EmoteEngine, EmoteLimit, EmoteMaskPool, MASK_SLOT_COUNT, MASK_TARGET_BASE, TARGET_MAIN,
};
use tjs2::{
    native_class, MemberFlags, NativeClassDef, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow,
    Value, Vm,
};

fn debug_emote_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("KRKR_RS_DEBUG_EMOTE").is_ok())
}

fn emote_trace(name: &str, args: &[Value]) {
    if !debug_emote_enabled() {
        return;
    }
    let mut out = String::from("[emote] ");
    out.push_str(name);
    for a in args {
        out.push(' ');
        match a {
            Value::Void => out.push_str("void"),
            Value::Null => out.push_str("null"),
            Value::Integer(i) => out.push_str(&format!("int({})", i)),
            Value::Real(r) => out.push_str(&format!("real({})", r)),
            Value::String(s) => out.push_str(&format!("str({:?})", &**s)),
            Value::Object(id) => out.push_str(&format!("obj({})", id.index())),
            Value::Octet(_) => out.push_str("octet"),
        }
    }
    eprintln!("{}", out);
}

static DECRYPT_KEY: AtomicI64 = AtomicI64::new(0);
static DECRYPT_FUNC: Mutex<Option<ObjId>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// PSB storage loading (MDF / seed / decrypt callback), mirroring emotefile.cpp
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct RawHeader {
    version: u16,
    encrypt: u16,
    offset_encrypt: u32,
    offset_names: u32,
    offset_strings: u32,
    offset_strings_data: u32,
    offset_chunk_offsets: u32,
    offset_chunk_lengths: u32,
    offset_chunk_data: u32,
    offset_entries: u32,
    checksum: u32,
    offset_extra_chunk_offsets: u32,
    offset_extra_chunk_lengths: u32,
    offset_extra_chunk_data: u32,
}

impl RawHeader {
    fn is_encrypted(&self) -> bool {
        self.offset_encrypt > 56 + 16
            || self.offset_names == 0
            || (self.version > 1
                && self.offset_encrypt != self.offset_names
                && self.offset_encrypt != 0)
    }
    fn header_length(&self) -> u32 {
        if self.version < 3 {
            40
        } else if self.version > 3 {
            56
        } else {
            44
        }
    }
}

fn read16(b: &[u8], off: usize) -> Option<u16> {
    if off + 2 > b.len() {
        return None;
    }
    Some(u16::from(b[off]) | (u16::from(b[off + 1]) << 8))
}

fn read32(b: &[u8], off: usize) -> Option<u32> {
    if off + 4 > b.len() {
        return None;
    }
    Some(u32::from(b[off]) | (u32::from(b[off + 1]) << 8) | (u32::from(b[off + 2]) << 16) | (u32::from(b[off + 3]) << 24))
}

fn write32(b: &mut [u8], off: usize, v: u32) {
    if off + 4 > b.len() {
        return;
    }
    b[off] = v as u8;
    b[off + 1] = (v >> 8) as u8;
    b[off + 2] = (v >> 16) as u8;
    b[off + 3] = (v >> 24) as u8;
}

fn parse_raw_header(b: &[u8]) -> Option<RawHeader> {
    let mut h = RawHeader::default();
    if b.len() < 16 {
        return None;
    }
    h.version = read16(b, 4)?;
    h.encrypt = read16(b, 6)?;
    h.offset_encrypt = read32(b, 8)?;
    h.offset_names = read32(b, 12)?;
    if (h.offset_names as usize) < b.len() {
        if b.len() < 40 {
            return None;
        }
        h.offset_strings = read32(b, 16)?;
        h.offset_strings_data = read32(b, 20)?;
        h.offset_chunk_offsets = read32(b, 24)?;
        h.offset_chunk_lengths = read32(b, 28)?;
        h.offset_chunk_data = read32(b, 32)?;
        h.offset_entries = read32(b, 36)?;
        if h.version > 2 {
            if b.len() < 44 {
                return None;
            }
            h.checksum = read32(b, 40)?;
        }
        if h.version > 3 {
            if b.len() < 56 {
                return None;
            }
            h.offset_extra_chunk_offsets = read32(b, 44)?;
            h.offset_extra_chunk_lengths = read32(b, 48)?;
            h.offset_extra_chunk_data = read32(b, 52)?;
        }
    }
    Some(h)
}

fn is_mdf_signature(b: &[u8]) -> bool {
    if b.len() < 4 {
        return false;
    }
    let lower = |c: u8| if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c };
    lower(b[0]) == b'M' && lower(b[1]) == b'D' && lower(b[2]) == b'F'
}

fn inflate_mdf(raw: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let size = read32(raw, 4)? as usize;
    let mut out = Vec::with_capacity(size);
    let mut dec = flate2::read::ZlibDecoder::new(&raw[8..]);
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

fn call_decrypt_func(vm: &mut Vm, func: &Value, raw: &mut Vec<u8>) -> Result<(), TjsThrow> {
    // Reference passes a CBinaryAccessor over the whole buffer; scripts index
    // and mutate it in place (headers plus optional compressed ranges).
    let len = raw.len();
    let bytes = std::mem::take(raw);
    let acc = crate::xp3filter::create_binary_accessor(vm, bytes)?;
    let buff = Value::Object(acc);
    let call_result = vm.call_value(
        func.clone(),
        None,
        vec![buff.clone(), Value::Integer(len as i64)],
    );
    if let Some(bytes) = crate::xp3filter::binary_accessor_bytes(vm, acc) {
        *raw = bytes;
    }
    let _ = vm.invalidate(buff);
    call_result?;
    Ok(())
}

fn decrypt_func_id(vm: &Vm) -> Option<ObjId> {
    let id = (*DECRYPT_FUNC.lock().unwrap_or_else(|e| e.into_inner()))?;
    let host = host_handle(vm)?;
    let host = host.borrow();
    let rooted = host
        .extra_gc_roots
        .iter()
        .any(|v| matches!(v, Value::Object(x) if *x == id));
    if rooted && vm.arena.get(id).is_some() {
        Some(id)
    } else {
        None
    }
}

fn load_emote_file(vm: &mut Vm, path: &str) -> Option<Rc<EmoteFile>> {
    let raw = krkr_core::main::plugin::storage_read_vm(vm, path)?;
    let mut raw = if is_mdf_signature(&raw) && raw.len() >= 8 {
        inflate_mdf(&raw)?
    } else {
        raw
    };
    let mut hdr = parse_raw_header(&raw)?;
    let seed = DECRYPT_KEY.load(Ordering::Relaxed);
    if seed > 0 {
        let mut cipher = PsbCipher::new();
        cipher.init(seed as u32);
        if hdr.is_encrypted() && (hdr.header_length() as usize) > raw.len() {
            let mut buf = [0u8; 4];
            let mut xor_field = |v: u32| -> u32 {
                buf.copy_from_slice(&v.to_le_bytes());
                cipher.xor_bytes(&mut buf);
                u32::from_le_bytes(buf)
            };
            hdr.offset_encrypt = xor_field(hdr.offset_encrypt);
            hdr.offset_names = xor_field(hdr.offset_names);
            hdr.offset_strings = xor_field(hdr.offset_strings);
            hdr.offset_strings_data = xor_field(hdr.offset_strings_data);
            hdr.offset_chunk_offsets = xor_field(hdr.offset_chunk_offsets);
            hdr.offset_chunk_lengths = xor_field(hdr.offset_chunk_lengths);
            hdr.offset_chunk_data = xor_field(hdr.offset_chunk_data);
            hdr.offset_entries = xor_field(hdr.offset_entries);
            if hdr.version > 2 {
                hdr.checksum = xor_field(hdr.checksum);
            }
            if hdr.version > 3 {
                hdr.offset_extra_chunk_offsets = xor_field(hdr.offset_extra_chunk_offsets);
                hdr.offset_extra_chunk_lengths = xor_field(hdr.offset_extra_chunk_lengths);
                hdr.offset_extra_chunk_data = xor_field(hdr.offset_extra_chunk_data);
            }
            write32(&mut raw, 8, hdr.offset_encrypt);
            write32(&mut raw, 12, hdr.offset_names);
            write32(&mut raw, 16, hdr.offset_strings);
            write32(&mut raw, 20, hdr.offset_strings_data);
            write32(&mut raw, 24, hdr.offset_chunk_offsets);
            write32(&mut raw, 28, hdr.offset_chunk_lengths);
            write32(&mut raw, 32, hdr.offset_chunk_data);
            write32(&mut raw, 36, hdr.offset_entries);
            if hdr.version > 2 {
                write32(&mut raw, 40, hdr.checksum);
            }
            if hdr.version > 3 {
                write32(&mut raw, 44, hdr.offset_extra_chunk_offsets);
                write32(&mut raw, 48, hdr.offset_extra_chunk_lengths);
                write32(&mut raw, 52, hdr.offset_extra_chunk_data);
            }
        }
        if hdr.version == 2 {
            let begin = hdr.offset_encrypt as usize;
            let end = hdr.offset_chunk_offsets as usize;
            if begin <= end && end <= raw.len() {
                cipher.xor_bytes(&mut raw[begin..end]);
            }
        }
    }
    if let Some(func_id) = decrypt_func_id(vm) {
        let func = Value::Object(func_id);
        if call_decrypt_func(vm, &func, &mut raw).is_err() {
            return None;
        }
        hdr = parse_raw_header(&raw)?;
    }
    if hdr.is_encrypted() && (hdr.header_length() as usize) > raw.len() {
        eprintln!("[emote] psb file is encrypted: {}", path);
        return None;
    }
    if raw.len() >= 8 {
        raw[6] &= !1u8;
    }
    let mut file = EmoteFile::new();
    if let Err(e) = file.load(&raw, false) {
        eprintln!("[emote] load failed {}: {}", path, e);
        return None;
    }
    Some(Rc::new(file))
}

fn psb_to_tjs(vm: &mut Vm, psb: &PsbReader, off: u32, depth: u32) -> Value {
    if depth > 64 {
        return Value::Void;
    }
    let kind = psb.kind_at(off);
    if kind == Kind::Null || kind == Kind::None {
        return Value::Void;
    }
    if kind == Kind::False {
        return Value::bool(false);
    }
    if kind == Kind::True {
        return Value::bool(true);
    }
    if kind >= Kind::NumberN0 && kind <= Kind::NumberN8 {
        let v = psb.read_int(off).unwrap_or(0);
        let width = kind.as_u8() - Kind::NumberN0.as_u8();
        if width <= 4 {
            return Value::Integer(v as i32 as i64);
        }
        return Value::Integer(v);
    }
    if kind == Kind::Float0 {
        return Value::Real(0.0);
    }
    if kind == Kind::Float || kind == Kind::Double {
        return Value::Real(psb.read_double(off).unwrap_or(0.0));
    }
    if kind >= Kind::ArrayN1 && kind <= Kind::ArrayN8 {
        let mut items = Vec::new();
        if let Some(values) = psb.array_values(off) {
            for v in values {
                items.push(Value::Integer(v as i32 as i64));
            }
        }
        return tjs2::new_array(vm, items);
    }
    if kind >= Kind::StringN1 && kind <= Kind::StringN4 {
        return Value::string(psb.read_string(off).unwrap_or_default());
    }
    if (kind >= Kind::ResourceN1 && kind <= Kind::ResourceN4)
        || (kind >= Kind::ExtraChunkN1 && kind <= Kind::ExtraChunkN4)
    {
        return Value::Void;
    }
    if kind == Kind::List {
        let values = psb.list_items(off).unwrap_or_default();
        let mut items = Vec::with_capacity(values.len());
        for item in values {
            items.push(psb_to_tjs(vm, psb, item, depth + 1));
        }
        return tjs2::new_array(vm, items);
    }
    if kind == Kind::Objects {
        let dict = tjs2::new_dictionary(vm);
        if let Some((keys, values)) = psb.object_entries(off) {
            for (k, v) in keys.iter().zip(values.iter()) {
                let val = psb_to_tjs(vm, psb, *v, depth + 1);
                let _ = vm.set_prop_value(&dict, k, val);
            }
        }
        return dict;
    }
    Value::Void
}

// ---------------------------------------------------------------------------
// Motion static namespace
// ---------------------------------------------------------------------------

fn motion_get_d3d_available(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(1))
}
fn motion_get_enable_d3d(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(ENABLE_D3D.load(Ordering::Relaxed)))
}
fn motion_set_enable_d3d(_vm: &mut Vm, _this: ObjId, v: Value) -> Result<(), TjsThrow> {
    ENABLE_D3D.store(tjs2::ops::truthy(&v), Ordering::Relaxed);
    Ok(())
}
fn motion_const_one(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(1))
}
fn motion_const_two(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(2))
}

static ENABLE_D3D: AtomicBool = AtomicBool::new(false);

native_class! {
    class MotionNamespace: MOTION_CLASS {
        name: "Motion";
        state: ();
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "getD3DAvailable" => motion_get_d3d_available),
            (getter "enableD3D" => motion_get_enable_d3d),
            (setter "enableD3D" => motion_set_enable_d3d),
            (static getter "MaskModeAlpha" => motion_const_one),
            (static getter "PlayFlagForce" => motion_const_one),
        }
    }
}

// ---------------------------------------------------------------------------
// Motion.ResourceManager
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ResourceManagerState {
    kag_window: Option<ObjId>,
    cache_size: i64,
    cache: BTreeMap<String, Rc<EmoteFile>>,
}

impl tjs2::NativeState for ResourceManagerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.kag_window {
            out.push(id);
        }
    }
}

fn make_adaptor(vm: &mut Vm, base: Value) -> Result<Value, TjsThrow> {
    let motion = vm.get_global("Motion");
    let cls = vm.get_prop_value(&motion, "SeparateLayerAdaptor")?;
    if cls.as_object().is_none() {
        return Err(TjsThrow::error("Motion.SeparateLayerAdaptor is not registered"));
    }
    vm.new_value(cls, vec![base])
}

fn ensure_motion_work_layer(vm: &mut Vm, kag_window: Option<ObjId>) -> Result<(), TjsThrow> {
    if !vm.get_global("motionWorkLayer").is_void() {
        return Ok(());
    }
    let Some(kw) = kag_window else {
        return Ok(());
    };
    let base = vm.get_prop_value(&Value::Object(kw), "poolLayer")?;
    if base.as_object().is_none() {
        return Ok(());
    }
    let adaptor = make_adaptor(vm, base)?;
    vm.set_prop_value(&Value::Object(vm.globals), "motionWorkLayer", adaptor)?;
    Ok(())
}

fn rm_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("rm_construct", args);
    let kw = args.first().and_then(|v| v.as_object());
    let size = arg_i64(args, 1);
    {
        let st = vm.native_state_mut::<ResourceManagerState>(this)?;
        st.kag_window = kw;
        st.cache_size = size;
    }
    ensure_motion_work_layer(vm, kw)?;
    Ok(Value::Void)
}

fn rm_load(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("rm_load", args);
    let path = arg_str(args, 0);
    let placed = {
        let p = krkr_core::main::plugin::storage_placed_path_vm(vm, &path);
        if p.is_empty() { path.clone() } else { p }
    };
    let cached = vm
        .native_state::<ResourceManagerState>(this)
        .ok()
        .and_then(|st| st.cache.get(&placed).cloned());
    let file = match cached {
        Some(f) => f,
        None => match load_emote_file(vm, &path) {
            Some(f) => {
                if let Ok(st) = vm.native_state_mut::<ResourceManagerState>(this) {
                    st.cache.insert(placed.clone(), f.clone());
                }
                f
            }
            None => return Ok(Value::Void),
        },
    };
    let psb = file.psb();
    Ok(psb_to_tjs(vm, &psb, psb.root_offset(), 0))
}

fn rm_unload(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let path = arg_str(args, 0);
    let placed = {
        let p = krkr_core::main::plugin::storage_placed_path_vm(vm, &path);
        if p.is_empty() { path.clone() } else { p }
    };
    let removed = vm
        .native_state_mut::<ResourceManagerState>(this)
        .ok()
        .and_then(|st| st.cache.remove(&placed));
    if let Some(file) = removed {
        emote_gpu::forget_file(file.uid());
    }
    Ok(Value::Void)
}

fn rm_unload_all(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let uids: Vec<u64> = vm
        .native_state::<ResourceManagerState>(this)
        .map(|st| st.cache.values().map(|f| f.uid()).collect())
        .unwrap_or_default();
    if let Ok(st) = vm.native_state_mut::<ResourceManagerState>(this) {
        st.cache.clear();
    }
    for uid in uids {
        emote_gpu::forget_file(uid);
    }
    Ok(Value::Void)
}

fn rm_clear_cache(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn rm_set_seed(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    DECRYPT_KEY.store(arg_i64(args, 0), Ordering::Relaxed);
    Ok(Value::Void)
}

fn rm_set_func(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let new_id = args.first().and_then(Value::as_object);
    let prev = {
        let mut slot = DECRYPT_FUNC.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *slot, new_id)
    };
    if let Some(h) = host_handle(vm) {
        let mut host = h.borrow_mut();
        if let Some(old) = prev {
            host.extra_gc_roots
                .retain(|v| !matches!(v, Value::Object(id) if *id == old));
        }
        if let Some(id) = new_id {
            host.extra_gc_roots.push(Value::Object(id));
        }
    }
    Ok(Value::Void)
}

native_class! {
    class ResourceManagerClass: RESOURCE_MANAGER_CLASS {
        name: "ResourceManager";
        state: ResourceManagerState;
        construct: rm_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "load" => rm_load),
            (method "unload" => rm_unload),
            (method "unloadAll" => rm_unload_all),
            (method "clearCache" => rm_clear_cache),
            (static method "setEmotePSBDecryptSeed" => rm_set_seed),
            (static method "setEmotePSBDecryptFunc" => rm_set_func),
        }
    }
}

// ---------------------------------------------------------------------------
// Motion.EmotePlayer / Motion.Player
// ---------------------------------------------------------------------------

struct PlayerState {
    rm: Option<ObjId>,
    is_motion: bool,
    engine: EmoteEngine,
    clock_passed: f64,
    playback_speed: f64,
    coord_x: EmoteTween,
    coord_y: EmoteTween,
    rotation: EmoteTween,
    scale: EmoteTween,
    scale_y: EmoteTween,
    forces: [[EmoteTween; 2]; 3],
    curr_coord_x: f64,
    curr_coord_y: f64,
    curr_cam_x: f32,
    curr_cam_y: f32,
    curr_angle: f64,
    curr_zx: f64,
    curr_zy: f64,
    motion_key: String,
    motion: String,
    chara: String,
    playing: bool,
    allplaying: bool,
    is_stop: bool,
    is_self_clear: bool,
    use_d3d: bool,
    tags: Value,
    pipo: i32,
    limit: EmoteLimit,
    width: i64,
    height: i64,
    render_method: EmoteRenderMethod,
    aff_trans: Matrix4,
    target_trans: Matrix4,
    soft_canvas: Vec<u8>,
    // Last prepared pose snapshot for contains/hitTest/getLayerGetter
    // (reference EmotePlayer::_hitFrame / _getterPreparedMotion).
    hit_input_to_clip: Matrix4,
    hit_width: f32,
    hit_height: f32,
    hit_ready: bool,
    getter_prepared_motion: Option<(u64, usize)>,
    pose_cache_valid: bool,
    pose_cache_tick: f64,
    pose_cache_transform: Matrix4,
    pose_cache_size: (usize, usize),
    pose_cache_motion: Option<(u64, usize)>,
    pose_cache_hit: Option<D3DPlayerHit>,
    pose_cache_time: Option<krkr_core::util::Instant>,
    pose_cache_vars: u64,
}

impl PlayerState {
    fn new(is_motion: bool) -> Self {
        let mut scale = EmoteTween::new();
        scale.from = 1.0;
        scale.to = 1.0;
        let mut scale_y = scale;
        scale_y.from = 1.0;
        scale_y.to = 1.0;
        PlayerState {
            rm: None,
            is_motion,
            engine: EmoteEngine::new(),
            clock_passed: -1.0,
            playback_speed: 1.0,
            coord_x: EmoteTween::new(),
            coord_y: EmoteTween::new(),
            rotation: EmoteTween::new(),
            scale,
            scale_y,
            forces: [[EmoteTween::new(); 2]; 3],
            curr_coord_x: 0.0,
            curr_coord_y: 0.0,
            curr_cam_x: 0.0,
            curr_cam_y: 0.0,
            curr_angle: 0.0,
            curr_zx: 1.0,
            curr_zy: 1.0,
            motion_key: String::new(),
            motion: String::new(),
            chara: String::new(),
            playing: false,
            allplaying: false,
            is_stop: false,
            is_self_clear: false,
            use_d3d: false,
            tags: Value::Void,
            pipo: 0,
            limit: EmoteLimit::default(),
            width: 0,
            height: 0,
            render_method: EmoteRenderMethod::default(),
            aff_trans: Matrix4::identity(),
            target_trans: Matrix4::identity(),
            soft_canvas: Vec::new(),
            hit_input_to_clip: Matrix4::identity(),
            hit_width: 0.0,
            hit_height: 0.0,
            hit_ready: false,
            getter_prepared_motion: None,
            pose_cache_valid: false,
            pose_cache_tick: -1.0,
            pose_cache_transform: Matrix4::identity(),
            pose_cache_size: (0, 0),
            pose_cache_motion: None,
            pose_cache_hit: None,
            pose_cache_time: None,
            pose_cache_vars: 0,
        }
    }
}

impl tjs2::NativeState for PlayerState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.rm {
            out.push(id);
        }
        if let Value::Object(id) = self.tags {
            out.push(id);
        }
    }
}

fn update_trans_mat(st: &mut PlayerState) {
    st.render_method.r#type = 3;
    st.render_method.opa = 1.0;
    if st.limit.width <= 0.0 || st.limit.height <= 0.0 {
        return;
    }
    let projection = emote_ortho(
        -st.limit.origin_x,
        st.limit.width - st.limit.origin_x,
        st.limit.height - st.limit.origin_y,
        -st.limit.origin_y,
        st.limit.z_max,
        -st.limit.z_max,
    );
    st.render_method.attachMat = projection
        .mul_mat4(&st.target_trans)
        .mul_mat4(&st.aff_trans);
    st.render_method.currCoordx = st.curr_coord_x as f32 + st.curr_cam_x;
    st.render_method.currCoordy = st.curr_coord_y as f32 + st.curr_cam_y;
    st.render_method.currCoordz = 0.0;
    st.render_method.currAngle = st.curr_angle as f32;
    st.render_method.currZx = st.curr_zx as f32;
    st.render_method.currZy = st.curr_zy as f32;
    st.render_method.originX = st.limit.origin_x;
    st.render_method.originY = st.limit.origin_y;
    st.render_method.width = st.limit.width;
    st.render_method.height = st.limit.height;
}

fn record_hit_frame(st: &mut PlayerState) {
    st.hit_input_to_clip = st.render_method.attachMat;
    st.hit_width = if st.limit.view_w > 0.0 {
        st.limit.view_w
    } else {
        st.limit.width
    };
    st.hit_height = if st.limit.view_h > 0.0 {
        st.limit.view_h
    } else {
        st.limit.height
    };
    st.hit_ready = true;
    st.getter_prepared_motion = st
        .engine
        .main_motion
        .as_ref()
        .map(|(f, i)| (f.uid(), *i));
}

fn reset_draw_area(st: &mut PlayerState, width: i64, height: i64) {
    if st.width != width || st.height != height || st.limit.origin_x != 0.0 || st.limit.origin_y != 0.0 {
        st.limit.origin_x = 0.0;
        st.limit.origin_y = 0.0;
        st.width = width;
        st.height = height;
        st.limit.width = width as f32;
        st.limit.height = height as f32;
        if st.engine.main_file.is_some() {
            st.limit.z_max = st.engine.get_z_max() * 2.0;
        }
        if st.limit.z_max < 30.0 {
            st.limit.z_max = 30.0;
        }
        update_trans_mat(st);
    }
}

fn emote_player_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rm = args.first().and_then(|v| v.as_object());
    {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        st.rm = rm;
        st.is_motion = false;
    }
    Ok(Value::Void)
}

fn player_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rm = args.first().and_then(|v| v.as_object());
    {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        st.rm = rm;
        st.is_motion = true;
    }
    Ok(Value::Void)
}

fn rm_cache_of(vm: &Vm, rm: Option<ObjId>) -> Vec<(String, Rc<EmoteFile>)> {
    match rm {
        Some(id) => vm
            .native_state::<ResourceManagerState>(id)
            .map(|r| r.cache.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    }
}

fn pl_play(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_play", args);
    let name = arg_str(args, 0);
    let rm = vm.native_state::<PlayerState>(this)?.rm;
    let cache = rm_cache_of(vm, rm);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.engine.reset_motion_clocks();
    st.engine.clear_emote_files();
    if st.engine.main_file.is_some() && !st.is_motion {
        let model = st.engine.main_file.clone().unwrap();
        let motion_index = model.find_motion(&model.base_chara, &model.base_motion);
        if motion_index >= 0 && (motion_index as usize) < model.motions.len() {
            st.engine.main_motion = Some((model.clone(), motion_index as usize));
        }
        st.clock_passed = 0.0;
        st.motion = name;
        st.playing = true;
        st.allplaying = true;
        st.is_self_clear = true;
    } else if !cache.is_empty() && st.is_motion {
        st.motion = name.clone();
        st.engine.main_motion = None;
        let chara = st.chara.clone();
        for (_, file) in &cache {
            if let Some(oi) = file.find_object(&chara) {
                for (mname, midx) in &file.objects[oi].motions {
                    if mname == &name && *midx < file.motions.len() {
                        st.engine.main_motion = Some((file.clone(), *midx));
                    }
                }
            }
            if st.engine.main_motion.is_some() {
                st.engine.main_file = Some(file.clone());
                break;
            }
        }
        st.clock_passed = 0.0;
        st.playing = true;
        st.allplaying = true;
        st.is_self_clear = true;
    } else {
        st.engine.main_file = None;
        st.engine.main_motion = None;
        for (_, file) in &cache {
            let motion_index = file.find_motion(&file.base_chara, &file.base_motion);
            if motion_index >= 0 && (motion_index as usize) < file.motions.len() {
                st.engine.main_file = Some(file.clone());
                st.engine.main_motion = Some((file.clone(), motion_index as usize));
                break;
            }
        }
        st.clock_passed = 0.0;
        st.motion = name;
        st.playing = true;
        st.allplaying = true;
        st.is_self_clear = false;
    }
    for (_, file) in &cache {
        st.engine.add_emote_file(file.clone());
    }
    st.is_stop = false;
    st.engine.reset();
    let (cx, cy, ang, zx, zy) = (
        st.curr_coord_x,
        st.curr_coord_y,
        st.curr_angle,
        st.curr_zx,
        st.curr_zy,
    );
    st.coord_x.set(cx, cx, 0.0, 0.0, 0.0);
    st.coord_y.set(cy, cy, 0.0, 0.0, 0.0);
    st.rotation.set(ang, ang, 0.0, 0.0, 0.0);
    st.scale.set(zx, zx, 0.0, 0.0, 0.0);
    st.scale_y.set(zy, zy, 0.0, 0.0, 0.0);
    for force in st.forces.iter_mut() {
        for axis in force.iter_mut() {
            let to = axis.to;
            axis.set(to, to, 0.0, 0.0, 0.0);
        }
    }
    Ok(Value::Void)
}

fn pl_init_physics(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_init_physics", args);
    let metadata = args.first().cloned().unwrap_or(Value::Void);
    let has_main = vm.native_state::<PlayerState>(this)?.engine.main_file.is_some();
    if !has_main {
        return Ok(Value::Void);
    }
    if metadata.as_object().is_none() {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        let model = st.engine.main_file.clone().unwrap();
        emote_reset_physics_from_file(&mut st.engine.physics, &model);
        return Ok(Value::Void);
    }
    let (bust_rules, hair_rules, parts_rules) = parse_physics_metadata(vm, &metadata);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    let bust_storage: Vec<BustControl> = bust_rules.iter().map(emote_to_bust_control).collect();
    let hair_storage: Vec<UniControl> = hair_rules.iter().map(emote_to_uni_control).collect();
    let parts_storage: Vec<UniControl> = parts_rules.iter().map(emote_to_uni_control).collect();
    let bust_refs: Vec<&BustControl> = bust_storage.iter().collect();
    let hair_refs: Vec<&UniControl> = hair_storage.iter().collect();
    let parts_refs: Vec<&UniControl> = parts_storage.iter().collect();
    st.engine.physics.reset(&bust_refs, &hair_refs, &parts_refs);
    Ok(Value::Void)
}

fn meta_member(vm: &mut Vm, obj: &Value, name: &str) -> Value {
    if obj.as_object().is_none() {
        return Value::Void;
    }
    vm.get_prop_value(obj, name).unwrap_or(Value::Void)
}

fn meta_number(vm: &mut Vm, obj: &Value, name: &str, target: &mut f64) {
    let v = meta_member(vm, obj, name);
    if !v.is_void() {
        let r = tjs2::ops::to_real(&v);
        if r.is_finite() {
            *target = r;
        }
    }
}

fn meta_string(vm: &mut Vm, obj: &Value, name: &str, target: &mut String) {
    let v = meta_member(vm, obj, name);
    if !v.is_void() {
        let s = tjs2::ops::to_string(&v);
        *target = s.split('\0').next().unwrap_or("").to_string();
    }
}

fn meta_vector3(vm: &mut Vm, obj: &Value, target: &mut [f64; 3]) {
    let x = &mut target[0];
    let mut vx = *x;
    meta_number(vm, obj, "x", &mut vx);
    let mut vy = target[1];
    meta_number(vm, obj, "y", &mut vy);
    let mut vz = target[2];
    meta_number(vm, obj, "z", &mut vz);
    target[0] = vx;
    target[1] = vy;
    target[2] = vz;
}

fn meta_array(vm: &mut Vm, obj: &Value, name: &str) -> Vec<Value> {
    let v = meta_member(vm, obj, name);
    match v.as_object() {
        Some(id) => vm.array_items(id).unwrap_or_default(),
        None => Vec::new(),
    }
}

fn parse_physics_metadata(
    vm: &mut Vm,
    metadata: &Value,
) -> (Vec<EmoteBustRule>, Vec<EmoteChainRule>, Vec<EmoteChainRule>) {
    let mut bust = Vec::new();
    for item in meta_array(vm, metadata, "bustControl") {
        if item.as_object().is_none() {
            continue;
        }
        let mut rule = EmoteBustRule {
            enabled: true,
            friction: 0.125,
            gravity: 0.3,
            spring: 0.03125,
            scale_x: 1.0,
            scale_y: 1.0,
            ..Default::default()
        };
        meta_string(vm, &item, "baseLayer", &mut rule.base_layer);
        meta_string(vm, &item, "label", &mut rule.label);
        meta_string(vm, &item, "var_lr", &mut rule.var_lr);
        meta_string(vm, &item, "var_ud", &mut rule.var_ud);
        let enabled = meta_member(vm, &item, "enabled");
        if !enabled.is_void() {
            rule.enabled = tjs2::ops::to_integer(&enabled) != 0;
        }
        meta_number(vm, &item, "gravity", &mut rule.gravity);
        meta_number(vm, &item, "spring", &mut rule.spring);
        meta_number(vm, &item, "friction", &mut rule.friction);
        meta_number(vm, &item, "scale_x", &mut rule.scale_x);
        meta_number(vm, &item, "scale_y", &mut rule.scale_y);
        let param = meta_member(vm, &item, "param");
        let op = meta_member(vm, &param, "op");
        meta_vector3(vm, &op, &mut rule.op);
        let p = meta_member(vm, &param, "p");
        meta_vector3(vm, &p, &mut rule.p);
        let pv = meta_member(vm, &param, "pv");
        meta_vector3(vm, &pv, &mut rule.pv);
        meta_number(vm, &param, "ofs", &mut rule.ofs);
        bust.push(rule);
    }
    let read_chains = |vm: &mut Vm, name: &str| -> Vec<EmoteChainRule> {
        let mut out = Vec::new();
        for item in meta_array(vm, metadata, name) {
            if item.as_object().is_none() {
                continue;
            }
            let mut rule = EmoteChainRule {
                enabled: true,
                b_rate: 0.00390625,
                gravity: 0.5,
                friction_x: 0.03125,
                friction_y: 0.09375,
                bend_spd: 0.0,
                bend_vol: 0.0,
                v_bound: 1.0,
                ..Default::default()
            };
            meta_string(vm, &item, "baseLayer", &mut rule.base_layer);
            meta_string(vm, &item, "label", &mut rule.label);
            meta_string(vm, &item, "var_lr", &mut rule.var_lr);
            meta_string(vm, &item, "var_ud", &mut rule.var_ud);
            meta_string(vm, &item, "var_lrm", &mut rule.var_lrm);
            let enabled = meta_member(vm, &item, "enabled");
            if !enabled.is_void() {
                rule.enabled = tjs2::ops::to_integer(&enabled) != 0;
            }
            meta_number(vm, &item, "gravity", &mut rule.gravity);
            meta_number(vm, &item, "b_rate", &mut rule.b_rate);
            meta_number(vm, &item, "bend_spd", &mut rule.bend_spd);
            meta_number(vm, &item, "bend_vol", &mut rule.bend_vol);
            meta_number(vm, &item, "friction_x", &mut rule.friction_x);
            meta_number(vm, &item, "friction_y", &mut rule.friction_y);
            meta_number(vm, &item, "ud_eft", &mut rule.ud_eft);
            meta_number(vm, &item, "v_bound", &mut rule.v_bound);
            let param = meta_member(vm, &item, "param");
            let op = meta_member(vm, &param, "op");
            meta_vector3(vm, &op, &mut rule.op);
            meta_number(vm, &param, "ofs", &mut rule.ofs);
            meta_number(vm, &param, "bendR", &mut rule.bend_r);
            meta_number(vm, &param, "bendS", &mut rule.bend_s);
            let lengths = meta_array(vm, &item, "length");
            let sx = meta_array(vm, &item, "scale_x");
            let sy = meta_array(vm, &item, "scale_y");
            let bp = meta_array(vm, &param, "bp");
            let p = meta_array(vm, &param, "p");
            let pv = meta_array(vm, &param, "pv");
            let count = lengths
                .len()
                .min(sx.len())
                .min(sy.len())
                .min(bp.len())
                .min(p.len())
                .min(pv.len());
            for j in 0..count {
                let mut seg = EmoteChainSegment {
                    length: tjs2::ops::to_real(&lengths[j]),
                    scale_x: tjs2::ops::to_real(&sx[j]),
                    scale_y: tjs2::ops::to_real(&sy[j]),
                    ..Default::default()
                };
                meta_vector3(vm, &bp[j], &mut seg.bp);
                meta_vector3(vm, &p[j], &mut seg.p);
                meta_vector3(vm, &pv[j], &mut seg.pv);
                rule.segments.push(seg);
            }
            out.push(rule);
        }
        out
    };
    let hair = read_chains(vm, "hairControl");
    let parts = read_chains(vm, "partsControl");
    (bust, hair, parts)
}

fn pl_clear(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_clear", args);
    let layer_val = args.first().cloned().unwrap_or(Value::Void);
    if let Some(lid) = resolve_layer(vm, &layer_val) {
        if let Ok(lst) = vm.native_state_mut::<LayerState>(lid) {
            lst.pixels.fill(0);
            lst.touch_image();
        }
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().need_render = true;
        }
    }
    if let Ok(st) = vm.native_state_mut::<PlayerState>(this) {
        st.hit_input_to_clip = Matrix4::identity();
        st.hit_width = 0.0;
        st.hit_height = 0.0;
        st.hit_ready = false;
        st.getter_prepared_motion = None;
    }
    Ok(Value::Void)
}

fn pl_progress(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ms = arg_f64(args, 0);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if st.is_stop
        || !ms.is_finite()
        || ms < 0.0
        || !st.playback_speed.is_finite()
        || st.playback_speed <= 0.0
    {
        return Ok(Value::Void);
    }
    let Some(model) = st.engine.main_file.clone() else {
        return Ok(Value::Void);
    };
    let Some((_, midx)) = st.engine.main_motion.clone() else {
        return Ok(Value::Void);
    };
    if st.clock_passed <= -1.0 {
        return Ok(Value::Void);
    }
    let frames = ms * (60.0 / 1000.0) * st.playback_speed;
    if st.is_motion {
        st.engine.advance_motion_time(frames);
    }
    st.engine.control_tick += frames;
    let tick = st.engine.control_tick;
    st.curr_coord_x = st.coord_x.value(tick);
    st.curr_coord_y = st.coord_y.value(tick);
    st.curr_angle = st.rotation.value(tick);
    st.curr_zx = st.scale.value(tick);
    st.curr_zy = st.scale_y.value(tick);
    let fx = [
        st.forces[0][0].value(tick),
        st.forces[0][1].value(tick),
    ];
    let hx = [
        st.forces[1][0].value(tick),
        st.forces[1][1].value(tick),
    ];
    let px = [
        st.forces[2][0].value(tick),
        st.forces[2][1].value(tick),
    ];
    st.engine.physics.bustForce = Vector3::new(fx[0], fx[1], 0.0);
    st.engine.physics.hairForce = Vector3::new(hx[0], hx[1], 0.0);
    st.engine.physics.partsForce = Vector3::new(px[0], px[1], 0.0);
    if st.playing {
        st.clock_passed += frames;
    }
    if !st.is_motion {
        st.engine.update_timeline_control(tick as f32);
        st.engine.update_eye_control(tick as f32);
    }
    let mut root = EmoteRenderMethod::default();
    root.r#type = 3;
    root.currCoordx = st.curr_coord_x as f32;
    root.currCoordy = st.curr_coord_y as f32;
    root.currAngle = st.curr_angle as f32;
    let model_scale = model.scale;
    let inv = if model_scale.is_finite() && model_scale > 0.0 {
        (1.0 / model_scale) as f32
    } else {
        1.0
    };
    root.currZx = inv;
    root.currZy = inv;
    st.engine.physics.rotation = emote_radians(st.curr_angle as f32) as f64;
    let mut phys_lim = st.limit;
    if phys_lim.width <= 0.0 {
        phys_lim.width = model.screen_width as f32;
    }
    if phys_lim.height <= 0.0 {
        phys_lim.height = model.screen_height as f32;
    }
    let phys_tick = if model.variable_names.is_empty() {
        st.clock_passed
    } else {
        0.0
    };
    st.engine.physics_sample(phys_tick as f32, &root, phys_lim);
    st.engine.physics_update(frames);
    if let Some(motion) = model.motions.get(midx) {
        if !st.is_motion && motion.loop_time < 0.0 && st.clock_passed > motion.last_time {
            st.playing = false;
        }
        if st.is_motion && motion.loop_time < 0.0 {
            let mut end_time = motion.sync_time;
            if end_time <= 0.0 {
                end_time = motion.self_sync_time;
            }
            if end_time <= 0.0 {
                end_time = motion.last_time;
            }
            if st.clock_passed > end_time {
                st.clock_passed = end_time;
                st.playing = false;
            }
        }
    }
    st.pipo = 1 - st.pipo;
    Ok(Value::Void)
}

fn resolve_layer(vm: &Vm, v: &Value) -> Option<ObjId> {
    let id = v.as_object()?;
    if let Ok(ad) = vm.native_state::<LayerAdaptorState>(id) {
        return ad.layer;
    }
    if vm.native_state::<LayerState>(id).is_ok() {
        return Some(id);
    }
    None
}

fn read_layer_pixels(vm: &Vm, layer_id: ObjId, w: i64, h: i64, canvas: &mut [u8]) {
    if let Ok(lst) = vm.native_state::<LayerState>(layer_id) {
        let dst_w = w.max(0) as usize;
        let src_w = lst.image_width.max(0) as usize;
        let rows = h.max(0) as usize;
        if src_w == dst_w {
            let n = dst_w.saturating_mul(rows).saturating_mul(4);
            if n <= canvas.len() && n <= lst.pixels.len() {
                canvas[..n].copy_from_slice(&lst.pixels[..n]);
                return;
            }
        }
        for y in 0..rows {
            let dst = y * dst_w * 4;
            let src = y * src_w * 4;
            let n = dst_w * 4;
            if dst + n <= canvas.len() && src + n <= lst.pixels.len() {
                canvas[dst..dst + n].copy_from_slice(&lst.pixels[src..src + n]);
            }
        }
    }
}

fn write_layer_pixels(vm: &mut Vm, layer_id: ObjId, w: i64, h: i64, canvas: &[u8]) -> Result<(), TjsThrow> {
    let lst = vm.native_state_mut::<LayerState>(layer_id)?;
    if lst.image_width < w || lst.image_height < h {
        let nw = lst.image_width.max(w);
        let nh = lst.image_height.max(h);
        lst.resize_image(nw, nh);
    }
    let src_w = w.max(0) as usize;
    let dst_w = lst.image_width.max(0) as usize;
    let rows = h.max(0) as usize;
    if src_w == dst_w {
        let n = src_w.saturating_mul(rows).saturating_mul(4);
        if n <= canvas.len() && n <= lst.pixels.len() {
            lst.pixels[..n].copy_from_slice(&canvas[..n]);
            lst.touch_image();
            if let Some(hh) = host_handle(vm) {
                hh.borrow_mut().need_render = true;
            }
            return Ok(());
        }
    }
    for y in 0..rows {
        let src = y * src_w * 4;
        let dst = y * dst_w * 4;
        let n = src_w * 4;
        if src + n <= canvas.len() && dst + n <= lst.pixels.len() {
            lst.pixels[dst..dst + n].copy_from_slice(&canvas[src..src + n]);
        }
    }
    lst.touch_image();
    if let Some(hh) = host_handle(vm) {
        hh.borrow_mut().need_render = true;
    }
    Ok(())
}

struct SoftIcon {
    width: i32,
    height: i32,
    rgba: Rc<Vec<u8>>,
}

/// Software E-mote host: feeds runtime meshes into the shared core mesh
/// rasteriser (`krkr_core::render::mesh`). The runtime stays renderer-agnostic.
pub struct SoftEmoteHost<'a> {
    width: i32,
    height: i32,
    main_target: &'a mut [u8],
    current_target: usize,
    mask: Option<usize>,
    blend_mode: i32,
    uniform_color: Option<[f32; 4]>,
    icons: Vec<SoftIcon>,
    icon_ids: HashMap<(u64, usize, usize), usize>,
    masks: Vec<Option<Vec<u8>>>,
    vertices: Vec<MeshVertex>,
    messages: Vec<String>,
}

impl<'a> SoftEmoteHost<'a> {
    pub fn new(width: i32, height: i32, target: &'a mut [u8]) -> Self {
        SoftEmoteHost {
            width: width.max(0),
            height: height.max(0),
            main_target: target,
            current_target: TARGET_MAIN,
            mask: None,
            blend_mode: 0,
            uniform_color: None,
            icons: Vec::new(),
            icon_ids: HashMap::new(),
            masks: (0..MASK_SLOT_COUNT).map(|_| None).collect(),
            vertices: Vec::new(),
            messages: Vec::new(),
        }
    }

    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    fn mask_slot_of(target: usize) -> Option<usize> {
        let idx = target.checked_sub(MASK_TARGET_BASE)?;
        if idx < MASK_SLOT_COUNT {
            Some(idx)
        } else {
            None
        }
    }

    fn ensure_mask_vec(&mut self, slot: usize) {
        if slot >= self.masks.len() {
            return;
        }
        let need = (self.width as usize).saturating_mul(self.height as usize);
        if self.masks[slot].as_ref().map(|v| v.len()).unwrap_or(0) != need {
            self.masks[slot] = Some(vec![0u8; need]);
        }
    }
}

impl<'a> emote::runtime::EmoteRenderHost for SoftEmoteHost<'a> {
    fn icon_texture(
        &mut self,
        file: &EmoteFile,
        source_idx: usize,
        icon_idx: usize,
    ) -> Option<usize> {
        let key = (file.uid(), source_idx, icon_idx);
        if let Some(&id) = self.icon_ids.get(&key) {
            return Some(id);
        }
        let Some(ic) = file
            .sources
            .get(source_idx)
            .and_then(|s| s.icons.get(icon_idx))
        else {
            self.messages.push("emote: bad icon index".into());
            return None;
        };
        let (w, h) = (ic.width as i32, ic.height as i32);
        let Some((iw, ih, rgba)) = file.icon_rgba(source_idx, icon_idx) else {
            self.messages
                .push(format!("emote: icon decode failed {}/{}", source_idx, icon_idx));
            return None;
        };
        if w != iw || h != ih {
            self.messages.push("emote: icon size mismatch".into());
        }
        let id = self.icons.len();
        self.icons.push(SoftIcon {
            width: iw,
            height: ih,
            rgba,
        });
        self.icon_ids.insert(key, id);
        Some(id)
    }

    fn set_target(&mut self, target: usize) {
        self.current_target = target;
    }

    fn set_mask(&mut self, mask: Option<usize>) {
        self.mask = mask;
    }

    fn set_blend(
        &mut self,
        blend_mode: i32,
        _opacity: f32,
        uniform_color: Option<[f32; 4]>,
        _color_modulation: [f32; 4],
    ) {
        self.blend_mode = blend_mode;
        self.uniform_color = if blend_mode == 21 {
            uniform_color
        } else {
            None
        };
    }

    fn clear_target(&mut self, target: usize) {
        if target == TARGET_MAIN {
            self.main_target.fill(0);
            return;
        }
        if let Some(slot) = Self::mask_slot_of(target) {
            self.ensure_mask_vec(slot);
            if let Some(buf) = self.masks[slot].as_mut() {
                buf.fill(0);
            }
        }
    }

    fn draw_mesh(
        &mut self,
        vertices: &[EmoteVertex],
        indices: &[u16],
        texture: usize,
        opacity: f32,
        color_modulation: [f32; 4],
    ) {
        if self.width <= 0
            || self.height <= 0
            || vertices.is_empty()
            || indices.len() < 3
            || self.blend_mode == 6
        {
            return;
        }
        let Some(icon) = self.icons.get(texture) else {
            return;
        };
        let (tw, th, pixels) = (icon.width, icon.height, icon.rgba.clone());
        if tw < 1 || th < 1 || pixels.len() < (tw as usize) * (th as usize) * 4 {
            return;
        }
        self.vertices.clear();
        self.vertices.reserve(vertices.len());
        for v in vertices {
            self.vertices.push(MeshVertex {
                x: v.x,
                y: v.y,
                u: v.u,
                v: v.v,
            });
        }
        let width = self.width;
        let height = self.height;
        let blend_mode = self.blend_mode;
        let uniform_color = self.uniform_color;
        let mask_id = self.mask;
        let tex = MeshTexture {
            pixels: pixels.as_slice(),
            width: tw,
            height: th,
        };
        if self.current_target == TARGET_MAIN {
            let mask_slot = mask_id.and_then(Self::mask_slot_of);
            let src_buf = mask_slot
                .filter(|s| *s < self.masks.len())
                .and_then(|s| self.masks[s].take());
            let params = MeshParams {
                width,
                height,
                opacity,
                color_modulation,
                blend_mode,
                uniform_color,
                mask: src_buf.as_deref(),
            };
            let mut target = MeshTarget::Rgba(&mut *self.main_target);
            mesh::draw_mesh(&mut target, &tex, &self.vertices, indices, &params);
            if let (Some(slot), Some(buf)) = (mask_slot, src_buf) {
                if slot < self.masks.len() {
                    self.masks[slot] = Some(buf);
                }
            }
        } else if let Some(dst_slot) = Self::mask_slot_of(self.current_target) {
            self.ensure_mask_vec(dst_slot);
            if let Some(mut dst_buf) = self.masks[dst_slot].take() {
                let src_slot = mask_id
                    .and_then(Self::mask_slot_of)
                    .filter(|s| *s != dst_slot);
                let src_buf = src_slot
                    .filter(|s| *s < self.masks.len())
                    .and_then(|s| self.masks[s].take());
                let params = MeshParams {
                    width,
                    height,
                    opacity,
                    color_modulation,
                    blend_mode,
                    uniform_color,
                    mask: src_buf.as_deref(),
                };
                let mut target = MeshTarget::Mask(&mut dst_buf[..]);
                mesh::draw_mesh(&mut target, &tex, &self.vertices, indices, &params);
                self.masks[dst_slot] = Some(dst_buf);
                if let (Some(slot), Some(buf)) = (src_slot, src_buf) {
                    if slot < self.masks.len() {
                        self.masks[slot] = Some(buf);
                    }
                }
            }
        }
    }

    fn log(&mut self, message: &str) {
        self.messages.push(message.to_string());
    }
}

fn pl_draw(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_draw", args);
    let target_val = args.first().cloned().unwrap_or(Value::Void);
    if let Some(layer_id) = resolve_layer(vm, &target_val) {
        return draw_to_layer(vm, this, layer_id);
    }
    if let Some(ad_id) = target_val.as_object() {
        if vm.native_state::<D3DAdaptorState>(ad_id).is_ok() {
            return draw_to_adaptor(vm, this, ad_id);
        }
    }
    Ok(Value::Void)
}

fn draw_to_adaptor(vm: &mut Vm, this: ObjId, ad_id: ObjId) -> Result<Value, TjsThrow> {
    let (w, h, org_x, org_y) = {
        let ad = vm.native_state::<D3DAdaptorState>(ad_id)?;
        (ad.width, ad.height, ad.org_x, ad.org_y)
    };
    if w <= 0 || h <= 0 {
        return Ok(Value::Void);
    }
    let (w, h) = {
        let mut st = vm.native_state_mut::<PlayerState>(this)?;
        if st.engine.main_file.is_none() || st.engine.main_motion.is_none() {
            return Ok(Value::Void);
        }
        st.width = w;
        st.height = h;
        st.limit.width = w as f32;
        st.limit.height = h as f32;
        st.limit.origin_x = org_x as f32 - (w as f32) / 2.0;
        st.limit.origin_y = org_y as f32 - (h as f32) / 2.0;
        st.limit.view_w = 0.0;
        st.limit.view_h = 0.0;
        if st.engine.main_file.is_some() {
            st.limit.z_max = st.engine.get_z_max() * 2.0;
        }
        if st.limit.z_max < 30.0 {
            st.limit.z_max = 30.0;
        }
        update_trans_mat(&mut st);
        let model = st.engine.main_file.clone().unwrap();
        let mut methods = vec![st.render_method.clone()];
        if model.is_mirror {
            methods[0].attachMat = emote_scale(&methods[0].attachMat, -1.0, 1.0, 1.0);
        }
        let tick = if model.variable_names.is_empty() {
            st.clock_passed
        } else {
            0.0
        };
        st.engine.progress(tick as f32, &methods, st.limit);
        record_hit_frame(&mut st);
        (st.width, st.height)
    };
    if debug_emote_enabled() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        if n % 120 == 0 {
            eprintln!("[emote] draw_to_adaptor n={} size={}x{}", n, w, h);
        }
    }
    let need = (w as usize)
        .saturating_mul(h as usize)
        .saturating_mul(4);
    let mut canvas = {
        let ad = vm.native_state_mut::<D3DAdaptorState>(ad_id)?;
        if ad.canvas.len() != need {
            ad.canvas.clear();
            ad.canvas.resize(need, 0);
        }
        std::mem::take(&mut ad.canvas)
    };
    if canvas.len() != need {
        canvas.clear();
        canvas.resize(need, 0);
    }
    let gpu_ok = {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        emote_gpu::render_emote_to_canvas(
            &mut st.engine,
            st.limit,
            w as u32,
            h as u32,
            false,
            &mut canvas,
        )
    };
    if !gpu_ok {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        let mut host = SoftEmoteHost::new(w as i32, h as i32, &mut canvas);
        let mut pool = EmoteMaskPool::default();
        st.engine.draw(&mut host, TARGET_MAIN, st.limit, &mut pool);
        for msg in host.take_messages().iter().take(4) {
            eprintln!("[emote] host: {}", msg);
        }
    }
    let ad = vm.native_state_mut::<D3DAdaptorState>(ad_id)?;
    ad.canvas = canvas;
    Ok(Value::Void)
}

/// The GPU-direct publish path leaves `LayerState::pixels` stale, so it is
/// only safe while the layer compositor will actually sample the published
/// frame. When rendering falls back to a CPU path (unsupported blend layers,
/// software compositor, active transitions on the target or an ancestor),
/// draw through the CPU bitmap path so fallback rendering stays correct.
fn gpu_layer_direct_usable(vm: &Vm, layer_id: ObjId) -> bool {
    krkr_core::classes::layer_core::layer_in_active_window(vm, layer_id)
        && !krkr_core::classes::layer_core::layer_or_ancestor_transition_active(vm, layer_id)
        && krkr_core::render::wgpu_layers::active_window_gpu_composite_supported(vm)
}

fn draw_to_layer(vm: &mut Vm, this: ObjId, layer_id: ObjId) -> Result<Value, TjsThrow> {
    let (lw, lh, lname, liw, lih) = {
        let lst = vm.native_state::<LayerState>(layer_id)?;
        (lst.width, lst.height, lst.name.clone(), lst.image_width, lst.image_height)
    };
    if debug_emote_enabled() {
        eprintln!("[emote] draw layer id={} name={:?} size={}x{} image={}x{}", layer_id.index(), lname, lw, lh, liw, lih);
    }
    if lw <= 0 || lh <= 0 {
        return Ok(Value::Void);
    }
    let (w, h, is_self_clear) = {
        let mut st = vm.native_state_mut::<PlayerState>(this)?;
        if st.engine.main_file.is_none() || st.engine.main_motion.is_none() {
            return Ok(Value::Void);
        }
        reset_draw_area(&mut st, lw, lh);
        update_trans_mat(&mut st);
        let model = st.engine.main_file.clone().unwrap();
        let mut methods = vec![st.render_method.clone()];
        if model.is_mirror {
            methods[0].attachMat = emote_scale(&methods[0].attachMat, -1.0, 1.0, 1.0);
        }
        let tick = if model.variable_names.is_empty() {
            st.clock_passed
        } else {
            0.0
        };
        st.engine.progress(tick as f32, &methods, st.limit);
        record_hit_frame(&mut st);
        (st.width, st.height, st.is_self_clear)
    };
    let mut canvas = {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        std::mem::take(&mut st.soft_canvas)
    };
    let need = (w as usize)
        .saturating_mul(h as usize)
        .saturating_mul(4);
    let clear = canvas.len() != need || is_self_clear || liw < w || lih < h;
    // Only publish via the GPU-direct path when the target layer is directly visible;
    // invisible offscreen work layers are read/copied through LayerState::pixels and must keep pixels updated.
    if clear
        && krkr_core::classes::layer_core::node_visible(vm, layer_id)
        && gpu_layer_direct_usable(vm, layer_id)
    {
        let version = {
            let lst = vm.native_state_mut::<LayerState>(layer_id)?;
            if lst.image_width < w || lst.image_height < h {
                let nw = lst.image_width.max(w);
                let nh = lst.image_height.max(h);
                lst.resize_image(nw, nh);
            }
            lst.touch_image();
            lst.pixel_version
        };
        let gpu_direct = {
            let st = vm.native_state_mut::<PlayerState>(this)?;
            emote_gpu::render_emote_to_layer_frame(
                &mut st.engine,
                st.limit,
                w as u32,
                h as u32,
                true,
                layer_id,
                version,
            )
        };
        if gpu_direct {
            if let Some(hh) = host_handle(vm) {
                hh.borrow_mut().need_render = true;
            }
            let st = vm.native_state_mut::<PlayerState>(this)?;
            st.soft_canvas = canvas;
            return Ok(Value::Void);
        }
    }
    if canvas.len() != need {
        canvas.clear();
        canvas.resize(need, 0);
    }
    if !clear {
        read_layer_pixels(vm, layer_id, w, h, &mut canvas);
    }
    let gpu_ok = {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        emote_gpu::render_emote_to_canvas(
            &mut st.engine,
            st.limit,
            w as u32,
            h as u32,
            clear,
            &mut canvas,
        )
    };
    if !gpu_ok {
        if clear {
            canvas.fill(0);
        }
        let st = vm.native_state_mut::<PlayerState>(this)?;
        let mut host = SoftEmoteHost::new(w as i32, h as i32, &mut canvas);
        let mut pool = EmoteMaskPool::default();
        st.engine.draw(&mut host, TARGET_MAIN, st.limit, &mut pool);
        for msg in host.take_messages().iter().take(4) {
            eprintln!("[emote] host: {}", msg);
        }
    }
    write_layer_pixels(vm, layer_id, w, h, &canvas)?;
    {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        st.soft_canvas = canvas;
    }
    Ok(Value::Void)
}

struct AssignSnapshot {
    rm: Option<ObjId>,
    is_motion: bool,
    motion_key: String,
    motion: String,
    chara: String,
    tags: Value,
    main_file: Option<Rc<EmoteFile>>,
    main_motion: Option<(Rc<EmoteFile>, usize)>,
    attach: Vec<Rc<EmoteFile>>,
    adaptive_mesh_fallback: bool,
    physics: emote::physics::PhysicsSimulation,
    curr_coord_x: f64,
    curr_coord_y: f64,
    curr_cam_x: f32,
    curr_cam_y: f32,
    curr_angle: f64,
    curr_zx: f64,
    curr_zy: f64,
    coord_x: EmoteTween,
    coord_y: EmoteTween,
    rotation: EmoteTween,
    scale: EmoteTween,
    scale_y: EmoteTween,
    forces: [[EmoteTween; 2]; 3],
    clock_passed: f64,
    playback_speed: f64,
    playing: bool,
    allplaying: bool,
    is_stop: bool,
    is_self_clear: bool,
    use_d3d: bool,
    pipo: i32,
    control: emote::runtime::EmoteControlState,
}

fn pl_assign(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_assign", args);
    let Some(src_id) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    if src_id == this {
        return Ok(Value::Void);
    }
    let snap = {
        let src = vm.native_state::<PlayerState>(src_id)?;
        AssignSnapshot {
            rm: src.rm,
            is_motion: src.is_motion,
            motion_key: src.motion_key.clone(),
            motion: src.motion.clone(),
            chara: src.chara.clone(),
            tags: src.tags.clone(),
            main_file: src.engine.main_file.clone(),
            main_motion: src.engine.main_motion.clone(),
            attach: src.engine.attach.clone(),
            adaptive_mesh_fallback: src.engine.adaptive_mesh_fallback,
            physics: src.engine.physics.clone(),
            curr_coord_x: src.curr_coord_x,
            curr_coord_y: src.curr_coord_y,
            curr_cam_x: src.curr_cam_x,
            curr_cam_y: src.curr_cam_y,
            curr_angle: src.curr_angle,
            curr_zx: src.curr_zx,
            curr_zy: src.curr_zy,
            coord_x: src.coord_x,
            coord_y: src.coord_y,
            rotation: src.rotation,
            scale: src.scale,
            scale_y: src.scale_y,
            forces: src.forces,
            clock_passed: src.clock_passed,
            playback_speed: src.playback_speed,
            playing: src.playing,
            allplaying: src.allplaying,
            is_stop: src.is_stop,
            is_self_clear: src.is_self_clear,
            use_d3d: src.use_d3d,
            pipo: src.pipo,
            control: src.engine.capture_controls(),
        }
    };
    let mut dst = vm.native_state_mut::<PlayerState>(this)?;
    dst.rm = snap.rm;
    dst.is_motion = snap.is_motion;
    dst.motion_key = snap.motion_key;
    dst.motion = snap.motion;
    dst.chara = snap.chara;
    dst.tags = snap.tags;
    dst.engine.main_file = snap.main_file;
    dst.engine.main_motion = snap.main_motion;
    dst.engine.attach = snap.attach;
    dst.engine.adaptive_mesh_fallback = snap.adaptive_mesh_fallback;
    dst.engine.physics = snap.physics;
    dst.curr_coord_x = snap.curr_coord_x;
    dst.curr_coord_y = snap.curr_coord_y;
    dst.curr_cam_x = snap.curr_cam_x;
    dst.curr_cam_y = snap.curr_cam_y;
    dst.curr_angle = snap.curr_angle;
    dst.curr_zx = snap.curr_zx;
    dst.curr_zy = snap.curr_zy;
    dst.coord_x = snap.coord_x;
    dst.coord_y = snap.coord_y;
    dst.rotation = snap.rotation;
    dst.scale = snap.scale;
    dst.scale_y = snap.scale_y;
    dst.forces = snap.forces;
    dst.clock_passed = snap.clock_passed;
    dst.playback_speed = snap.playback_speed;
    dst.playing = snap.playing;
    dst.allplaying = snap.allplaying;
    dst.is_stop = snap.is_stop;
    dst.is_self_clear = snap.is_self_clear;
    dst.use_d3d = snap.use_d3d;
    dst.pipo = snap.pipo;
    dst.engine.restore_controls(&snap.control);
    dst.hit_input_to_clip = Matrix4::identity();
    dst.hit_width = 0.0;
    dst.hit_height = 0.0;
    dst.hit_ready = false;
    dst.getter_prepared_motion = None;
    update_trans_mat(&mut dst);
    Ok(Value::Void)
}

fn pl_set_coord(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_f64(args, 0);
    let y = arg_f64(args, 1);
    let time = arg_f64(args, 2);
    let easing = arg_f64(args, 3);
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    let (cx, cy) = (st.curr_coord_x, st.curr_coord_y);
    st.coord_x.set(cx, x, tick, time, easing);
    st.coord_y.set(cy, y, tick, time, easing);
    if time <= 0.0 {
        st.curr_coord_x = x;
        st.curr_coord_y = y;
    }
    update_trans_mat(&mut st);
    Ok(Value::Void)
}

fn pl_set_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let value = arg_f64(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    let (zx, zy) = (st.curr_zx, st.curr_zy);
    st.scale.set(zx, value, tick, time, easing);
    st.scale_y.set(zy, value, tick, time, easing);
    if time <= 0.0 {
        st.curr_zx = value;
        st.curr_zy = value;
    }
    update_trans_mat(&mut st);
    Ok(Value::Void)
}

fn pl_set_rotate(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let rotate = emote_degrees(arg_f64(args, 0) as f32) as f64;
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    let cur = st.curr_angle;
    st.rotation.set(cur, rotate, tick, time, easing);
    if time <= 0.0 {
        st.curr_angle = rotate;
    }
    update_trans_mat(&mut st);
    Ok(Value::Void)
}

fn pl_set_color(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn pl_set_variable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let value = arg_f64(args, 1);
    let time = arg_f64(args, 2);
    let easing = arg_f64(args, 3);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        st.engine.set_variable(&name, value, time, easing);
    }
    Ok(Value::Void)
}

fn pl_get_variable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let st = vm.native_state::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        return Ok(Value::Real(st.engine.get_variable(&name)));
    }
    Ok(Value::Real(0.0))
}

fn pl_set_outer_force(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let ofx = arg_f64(args, 1);
    let ofy = arg_f64(args, 2);
    let time = arg_f64(args, 3);
    let easing = arg_f64(args, 4);
    let index = match name.as_str() {
        "bust" => 0,
        "hair" => 1,
        "parts" => 2,
        _ => return Ok(Value::Void),
    };
    if !ofx.is_finite() || !ofy.is_finite() {
        return Ok(Value::Void);
    }
    let st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    let cur_x = st.forces[index][0].value(tick);
    let cur_y = st.forces[index][1].value(tick);
    st.forces[index][0].set(cur_x, ofx, tick, time, easing);
    st.forces[index][1].set(cur_y, ofy, tick, time, easing);
    Ok(Value::Void)
}

fn pl_set_draw_affine(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let a = arg_f64(args, 0) as f32;
    let b = arg_f64(args, 1) as f32;
    let c = arg_f64(args, 2) as f32;
    let d = arg_f64(args, 3) as f32;
    let tx = arg_i64(args, 4) as f32;
    let ty = arg_i64(args, 5) as f32;
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        st.aff_trans = Matrix4::from_values(
            a, -c, 0.0, 0.0, -b, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, 0.0, 1.0,
        );
        update_trans_mat(&mut st);
    }
    Ok(Value::Void)
}

fn pl_set_camera_offset(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_i64(args, 0) as f32;
    let h = arg_i64(args, 1) as f32;
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.curr_cam_x = w;
    st.curr_cam_y = h;
    Ok(Value::Void)
}

fn pl_start_wind(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let start = arg_f64(args, 0);
    let goal = arg_f64(args, 1);
    let speed = arg_f64(args, 2);
    let pmin = arg_f64(args, 3);
    let pmax = arg_f64(args, 4);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.engine.physics.start_wind(start, goal, speed, pmin, pmax);
    Ok(Value::Void)
}

fn pl_stop_wind(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.engine.physics.stop_wind();
    Ok(Value::Void)
}

fn emote_hit_point(st: &PlayerState, x: f32, y: f32, local: bool) -> Option<(f32, f32)> {
    if !st.hit_ready || st.hit_width <= 0.0 || st.hit_height <= 0.0 {
        return None;
    }
    let (nx, ny) = if local {
        let clip = st
            .hit_input_to_clip
            .mul_vec4(&Vector4 { x, y, z: 0.0, w: 1.0 });
        (clip.x, -clip.y)
    } else {
        (x * 2.0 / st.hit_width - 1.0, y * 2.0 / st.hit_height - 1.0)
    };
    if !nx.is_finite() || !ny.is_finite() || nx < -1.0 || nx >= 1.0 || ny < -1.0 || ny >= 1.0 {
        return None;
    }
    Some((nx, ny))
}

fn emote_player_hit_impl(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    is_contains: bool,
) -> Result<Value, TjsThrow> {
    if args.len() != 2 && args.len() != 3 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let (label, x, y) = if args.len() == 3 {
        (Some(arg_str(args, 0)), arg_f64(args, 1), arg_f64(args, 2))
    } else {
        (None, arg_f64(args, 0), arg_f64(args, 1))
    };
    let st = vm.native_state_mut::<PlayerState>(this)?;
    let local = is_contains && label.is_some();
    let hit = match emote_hit_point(&st, x as f32, y as f32, local) {
        Some((nx, ny)) => st.engine.pose_contains_path(&[], nx, ny, label.as_deref()),
        None => false,
    };
    Ok(Value::bool(hit))
}

fn pl_contains(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_player_hit_impl(vm, this, args, true)
}

fn pl_hit_test(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_player_hit_impl(vm, this, args, false)
}

fn pl_skip(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    for tween in [
        &mut st.coord_x,
        &mut st.coord_y,
        &mut st.rotation,
        &mut st.scale,
        &mut st.scale_y,
    ] {
        tween.duration = 0.0;
    }
    st.curr_coord_x = st.coord_x.value(tick);
    st.curr_coord_y = st.coord_y.value(tick);
    st.curr_angle = st.rotation.value(tick);
    st.curr_zx = st.scale.value(tick);
    st.curr_zy = st.scale_y.value(tick);
    for force in st.forces.iter_mut() {
        force[0].duration = 0.0;
        force[1].duration = 0.0;
    }
    st.engine.skip_controls();
    update_trans_mat(&mut st);
    Ok(Value::Void)
}

fn pl_skip_to_sync(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if let Some(model) = st.engine.main_file.clone() {
        if st.engine.main_motion.is_some() {
            st.clock_passed = model.sync_time as f64;
        }
    }
    Ok(Value::Void)
}

fn pl_pass(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn pl_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_stop", &[]);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.is_stop = true;
    st.playing = false;
    st.allplaying = false;
    Ok(Value::Void)
}

fn pl_play_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let flags = arg_i64(args, 1) as i32;
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        let tick = st.engine.control_tick as f32;
        st.engine.start_timeline(tick, &name, flags);
    }
    Ok(Value::Void)
}

fn pl_stop_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = if args.is_empty() { String::new() } else { arg_str(args, 0) };
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        st.engine.stop_timeline(&name);
    }
    Ok(Value::Void)
}

fn pl_get_timeline_playing(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = if args.is_empty() { String::new() } else { arg_str(args, 0) };
    let st = vm.native_state::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        return Ok(Value::bool(st.engine.check_timeline(&name)));
    }
    Ok(Value::bool(false))
}

fn pl_get_loop_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let st = vm.native_state::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        if let Some((begin, end)) = st.engine.timeline_loop_bounds(&name) {
            return Ok(Value::bool(begin >= 0 && end > begin));
        }
    }
    Ok(Value::bool(false))
}

fn pl_get_timeline_total(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let st = vm.native_state::<PlayerState>(this)?;
    if st.engine.main_file.is_some() {
        return Ok(Value::Real(st.engine.timeline_total_frames(&name)));
    }
    Ok(Value::Real(0.0))
}

fn timeline_label_list(vm: &mut Vm, this: ObjId, diff: i32) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<PlayerState>(this)?;
    let mut seen = BTreeSet::new();
    let mut labels = Vec::new();
    for file in st.engine.files() {
        for t in &file.timelines {
            if t.diff != diff {
                continue;
            }
            let label = t.label.split('\0').next().unwrap_or("").to_string();
            if seen.insert(label.clone()) {
                labels.push(Value::string(label));
            }
        }
    }
    Ok(tjs2::new_array(vm, labels))
}

fn pl_get_main_timeline_labels(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    timeline_label_list(vm, this, 0)
}

fn pl_get_diff_timeline_labels(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    timeline_label_list(vm, this, 1)
}

fn pl_set_timeline_blend(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let ratio = arg_f64(args, 1);
    let time = arg_f64(args, 2);
    let easing = arg_f64(args, 3);
    let stop = args.get(4).map(tjs2::ops::truthy).unwrap_or(false);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.engine.blend_timeline(&name, ratio, time, easing, stop);
    Ok(Value::Void)
}

fn pl_fade_in_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    {
        let st = vm.native_state_mut::<PlayerState>(this)?;
        let tick = st.engine.control_tick as f32;
        if !st.engine.check_timeline(&name) {
            st.engine.start_timeline(tick, &name, 0);
            st.engine.blend_timeline(&name, 0.0, 0.0, 0.0, false);
        }
        st.engine.blend_timeline(&name, 1.0, time, easing, false);
    }
    Ok(Value::Void)
}

fn pl_fade_out_timeline(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let time = arg_f64(args, 1);
    let easing = arg_f64(args, 2);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.engine.blend_timeline(&name, 0.0, time, easing, true);
    Ok(Value::Void)
}

fn pl_get_playing_timeline_info(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let info = {
        let st = vm.native_state::<PlayerState>(this)?;
        st.engine.playing_timeline_info()
    };
    let mut items = Vec::with_capacity(info.len());
    for (label, flags, blend) in info {
        let obj = tjs2::new_dictionary(vm);
        let _ = vm.set_prop_value(&obj, "label", Value::string(label));
        let _ = vm.set_prop_value(&obj, "flags", Value::Integer(flags as i64));
        let _ = vm.set_prop_value(&obj, "blendRatio", Value::Real(blend));
        items.push(obj);
    }
    Ok(tjs2::new_array(vm, items))
}

fn pl_get_variable_frame_list(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let main = {
        let st = vm.native_state::<PlayerState>(this)?;
        st.engine.main_file.clone()
    };
    let Some(file) = main else {
        return Ok(Value::Void);
    };
    let psb = file.psb();
    let root = psb.root_offset();
    let Some(metadata) = psb.object_member(root, "metadata") else {
        return Ok(Value::Void);
    };
    let Some(var_list) = psb.object_member(metadata, "variableList") else {
        return Ok(Value::Void);
    };
    let items = psb.list_items(var_list).or_else(|| psb.array_values(var_list).map(|_| Vec::new()));
    let Some(items) = items else {
        return Ok(Value::Void);
    };
    for item in items {
        if let Some(label) = psb.object_member(item, "label") {
            if psb.read_string(label).as_deref() == Some(name.as_str()) {
                if let Some(fl) = psb.object_member(item, "frameList") {
                    return Ok(psb_to_tjs(vm, &psb, fl, 0));
                }
            }
        }
    }
    Ok(Value::Void)
}

fn pl_get_command_list(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let pipo = vm.native_state::<PlayerState>(this).map(|s| s.pipo).unwrap_or(0);
    Ok(tjs2::new_array(vm, vec![Value::Integer(pipo as i64)]))
}

#[derive(Default)]
struct MotionObjState {
    player: Option<ObjId>,
    path: Vec<String>,
    is_shape: bool,
    shape: String,
}

impl tjs2::NativeState for MotionObjState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.player {
            out.push(id);
        }
    }
}

fn new_motion_obj(
    vm: &mut Vm,
    player: ObjId,
    path: Vec<String>,
    is_shape: bool,
    shape: String,
) -> Result<ObjId, TjsThrow> {
    vm.new_native_instance(
        &MOTION_OBJ_CLASS,
        Box::new(MotionObjState {
            player: Some(player),
            path,
            is_shape,
            shape,
        }),
    )
}

fn make_layer_getter(
    vm: &mut Vm,
    player: ObjId,
    base_path: &[String],
    name: &str,
) -> Result<Value, TjsThrow> {
    let (sub_path, shape_area) = {
        let st = vm.native_state_mut::<PlayerState>(player)?;
        let sub = st.engine.pose_find_descendant(base_path, name);
        let area = if sub.is_none() {
            st.engine.pose_find_shape(base_path, name).map(|(_, a)| a)
        } else {
            None
        };
        (sub, area)
    };
    let dict = tjs2::new_dictionary(vm);
    if let Some(path) = sub_path {
        let obj = new_motion_obj(vm, player, path, false, String::new())?;
        let val = Value::Object(obj);
        let _ = vm.set_prop_value(&dict, "motion", val.clone());
        let _ = vm.set_prop_value(&dict, "shape", val);
    } else if let Some(area) = shape_area {
        let obj = new_motion_obj(vm, player, base_path.to_vec(), true, name.to_string())?;
        let obj_val = Value::Object(obj);
        let _ = vm.set_prop_value(&obj_val, "l", Value::Real(area.left as f64));
        let _ = vm.set_prop_value(&obj_val, "t", Value::Real(area.top as f64));
        let _ = vm.set_prop_value(&obj_val, "w", Value::Real(area.width as f64));
        let _ = vm.set_prop_value(&obj_val, "h", Value::Real(area.height as f64));
        let _ = vm.set_prop_value(
            &obj_val,
            "shapeType",
            Value::Integer(area.shape_type as i64),
        );
        let _ = vm.set_prop_value(&dict, "shape", obj_val);
    }
    Ok(dict)
}

fn ensure_pose_for_layer_getter(st: &mut PlayerState, name: &str) {
    let main_key = st
        .engine
        .main_motion
        .as_ref()
        .map(|(f, i)| (f.uid(), *i));
    let missing = !st.hit_ready
        || !st.engine.has_pose_root()
        || (st.engine.pose_find_descendant(&[], name).is_none()
            && st.engine.pose_find_shape(&[], name).is_none());
    if !missing || main_key.is_none() || st.getter_prepared_motion == main_key {
        return;
    }
    if st.limit.width <= 0.0 || st.limit.height <= 0.0 {
        let (sw, sh) = match &st.engine.main_file {
            Some(model) => {
                let sw = if model.screen_width > 0 {
                    model.screen_width as f32
                } else if st.curr_coord_x > 0.0 {
                    (st.curr_coord_x * 2.0) as f32
                } else {
                    1280.0
                };
                let sh = if model.screen_height > 0 {
                    model.screen_height as f32
                } else if st.curr_coord_y > 0.0 {
                    (st.curr_coord_y * 2.0) as f32
                } else {
                    720.0
                };
                (sw, sh)
            }
            None => (1280.0, 720.0),
        };
        st.limit.origin_x = 0.0;
        st.limit.origin_y = 0.0;
        st.limit.width = sw;
        st.limit.height = sh;
        st.limit.view_w = 0.0;
        st.limit.view_h = 0.0;
        st.limit.z_max = (st.engine.get_z_max() * 2.0).max(30.0);
    }
    update_trans_mat(st);
    let Some(model) = st.engine.main_file.clone() else {
        return;
    };
    let mut methods = vec![st.render_method.clone()];
    if model.is_mirror {
        methods[0].attachMat = emote_scale(&methods[0].attachMat, -1.0, 1.0, 1.0);
    }
    let tick = if model.variable_names.is_empty() {
        st.clock_passed
    } else {
        0.0
    };
    st.engine.progress(tick as f32, &methods, st.limit);
    record_hit_frame(st);
}

fn pl_get_layer_getter(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let name = arg_str(args, 0);
    {
        let mut st = vm.native_state_mut::<PlayerState>(this)?;
        ensure_pose_for_layer_getter(&mut st, &name);
    }
    make_layer_getter(vm, this, &[], &name)
}

fn pl_get_layer_motion(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let getter = pl_get_layer_getter(vm, this, args)?;
    Ok(vm.get_prop_value(&getter, "motion")?)
}

fn mo_hit_impl(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    is_contains: bool,
) -> Result<Value, TjsThrow> {
    if args.len() != 2 && args.len() != 3 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let (label_arg, x, y) = if args.len() == 3 {
        (Some(arg_str(args, 0)), arg_f64(args, 1), arg_f64(args, 2))
    } else {
        (None, arg_f64(args, 0), arg_f64(args, 1))
    };
    let (player, path, is_shape, shape) = {
        let s = vm.native_state::<MotionObjState>(this)?;
        (s.player, s.path.clone(), s.is_shape, s.shape.clone())
    };
    let Some(player_id) = player else {
        return Ok(Value::bool(false));
    };
    let Ok(st) = vm.native_state_mut::<PlayerState>(player_id) else {
        return Ok(Value::bool(false));
    };
    let local = is_contains && label_arg.is_some();
    let Some((nx, ny)) = emote_hit_point(&st, x as f32, y as f32, local) else {
        return Ok(Value::bool(false));
    };
    let label = if is_shape {
        Some(shape.as_str())
    } else {
        label_arg.as_deref()
    };
    let hit = st.engine.pose_contains_path(&path, nx, ny, label);
    Ok(Value::bool(hit))
}

fn mo_contains(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    mo_hit_impl(vm, this, args, true)
}

fn mo_hit_test(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    mo_hit_impl(vm, this, args, false)
}

fn mo_get_layer_getter(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let name = arg_str(args, 0);
    let (player, path) = {
        let s = vm.native_state::<MotionObjState>(this)?;
        (s.player, s.path.clone())
    };
    let Some(player_id) = player else {
        return Ok(tjs2::new_dictionary(vm));
    };
    if vm.native_state::<PlayerState>(player_id).is_err() {
        return Ok(tjs2::new_dictionary(vm));
    }
    make_layer_getter(vm, player_id, &path, &name)
}

fn mo_get_layer_motion(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let name = arg_str(args, 0);
    let (player, path) = {
        let s = vm.native_state::<MotionObjState>(this)?;
        (s.player, s.path.clone())
    };
    let Some(player_id) = player else {
        return Ok(Value::Void);
    };
    let found = {
        let Ok(st) = vm.native_state::<PlayerState>(player_id) else {
            return Ok(Value::Void);
        };
        st.engine.pose_find_descendant(&path, &name)
    };
    match found {
        Some(found_path) => {
            let obj = new_motion_obj(vm, player_id, found_path, false, String::new())?;
            Ok(Value::Object(obj))
        }
        None => Ok(Value::Void),
    }
}

fn mo_set_variable(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("bad parameter count"));
    }
    let name = arg_str(args, 0);
    let value = arg_f64(args, 1);
    let player = { vm.native_state::<MotionObjState>(this)?.player };
    if let Some(player_id) = player {
        if let Ok(st) = vm.native_state_mut::<PlayerState>(player_id) {
            if st.engine.main_file.is_some() {
                st.engine.set_variable(&name, value, 0.0, 0.0);
            }
        }
    }
    Ok(Value::Void)
}

native_class! {
    class MotionObjImpl: MOTION_OBJ_CLASS {
        name: "MotionObj";
        state: MotionObjState;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "contains" => mo_contains),
            (method "hitTest" => mo_hit_test),
            (method "getLayerGetter" => mo_get_layer_getter),
            (method "getLayerMotion" => mo_get_layer_motion),
            (method "setVariable" => mo_set_variable),
        }
    }
}

fn pl_set_flip(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let is_flip = arg_bool(args, 0);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if is_flip {
        st.curr_zy = -st.curr_zy;
        let tick = st.engine.control_tick;
        let zy = st.curr_zy;
        st.scale_y.set(zy, zy, tick, 0.0, 0.0);
    }
    Ok(Value::Void)
}

fn pl_set_slant(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn pl_set_zoom(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_f64(args, 0);
    let y = arg_f64(args, 1);
    let mut st = vm.native_state_mut::<PlayerState>(this)?;
    let tick = st.engine.control_tick;
    st.curr_zx = x;
    st.curr_zy = y;
    st.scale.set(x, x, tick, 0.0, 0.0);
    st.scale_y.set(y, y, tick, 0.0, 0.0);
    update_trans_mat(&mut st);
    Ok(Value::Void)
}

fn player_animating_of(st: &PlayerState) -> bool {
    let tick = st.engine.control_tick;
    let mut animating = st.playing
        || !st.coord_x.done(tick)
        || !st.coord_y.done(tick)
        || !st.rotation.done(tick)
        || !st.scale.done(tick)
        || !st.scale_y.done(tick);
    if !animating {
        animating = st.engine.controls_animating();
    }
    if !animating {
        for force in &st.forces {
            if !force[0].done(tick) || !force[1].done(tick) {
                animating = true;
                break;
            }
        }
    }
    if !animating {
        for (label, flags, _) in st.engine.playing_timeline_info() {
            if flags & 2 == 0 && st.engine.timeline_total_frames(&label) >= 1.0 {
                animating = true;
                break;
            }
        }
    }
    animating
}

fn pl_get_animating(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<PlayerState>(this)?;
    Ok(Value::bool(player_animating_of(&st)))
}

fn pl_set_animating(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_bool(args, 0);
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.playing = v;
    Ok(Value::Void)
}

fn pl_get_playing(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<PlayerState>(this)?.playing))
}
fn pl_set_playing(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_bool(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.playing = v;
    Ok(Value::Void)
}
fn pl_get_allplaying(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<PlayerState>(this)?.allplaying))
}
fn pl_set_allplaying(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_bool(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.allplaying = v;
    Ok(Value::Void)
}
fn pl_get_use_d3d(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<PlayerState>(this)?.use_d3d))
}
fn pl_set_use_d3d(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_bool(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.use_d3d = v;
    Ok(Value::Void)
}

fn loop_time_of(st: &PlayerState) -> i64 {
    let Some(model) = &st.engine.main_file else {
        return 0;
    };
    let Some(first_obj) = model.objects.iter().min_by(|a, b| a.name.cmp(&b.name)) else {
        return 0;
    };
    let Some(first_motion) = first_obj.motions.iter().min_by(|a, b| a.0.cmp(&b.0)) else {
        return 0;
    };
    let idx = first_motion.1;
    model
        .motions
        .get(idx)
        .map(|m| m.loop_time as i64)
        .unwrap_or(0)
}

fn pl_get_loop_time(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<PlayerState>(this)?;
    Ok(Value::Integer(loop_time_of(st)))
}
fn pl_set_loop_time(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Err(TjsThrow::error("reject to set loopTime"))
}
fn pl_get_motion_key(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<PlayerState>(this)?.motion_key.clone()))
}
fn pl_set_motion_key(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let key = arg_str(args, 0);
    let rm = vm.native_state::<PlayerState>(this)?.rm;
    let file = rm.and_then(|id| {
        vm.native_state::<ResourceManagerState>(id)
            .ok()
            .and_then(|r| r.cache.get(&key).cloned())
    });
    let st = vm.native_state_mut::<PlayerState>(this)?;
    st.motion_key = key;
    st.engine.main_file = file;
    Ok(Value::Void)
}
fn pl_get_motion(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<PlayerState>(this)?.motion.clone()))
}
fn pl_set_motion(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_str(args, 0);
    let call = [Value::string(v), Value::Integer(0)];
    pl_play(vm, this, &call)
}
fn pl_get_chara(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<PlayerState>(this)?.chara.clone()))
}
fn pl_set_chara(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("pl_set_chara", args);
    let v = arg_str(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.chara = v;
    Ok(Value::Void)
}
fn pl_get_variable_keys(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let names: Vec<String> = {
        let st = vm.native_state::<PlayerState>(this)?;
        match &st.engine.main_file {
            Some(model) => {
                let set: BTreeSet<String> = model.variable_names.iter().cloned().collect();
                set.into_iter().collect()
            }
            None => Vec::new(),
        }
    };
    Ok(tjs2::new_array(
        vm,
        names.into_iter().map(Value::string).collect(),
    ))
}
fn pl_set_variable_keys(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Err(TjsThrow::error("reject to set variableKeys"))
}
fn pl_get_tick_count(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PlayerState>(this)?.clock_passed))
}
fn pl_set_tick_count(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_f64(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.clock_passed = v;
    Ok(Value::Void)
}
fn pl_get_speed(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PlayerState>(this)?.playback_speed))
}
fn pl_set_speed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_f64(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.playback_speed = v;
    Ok(Value::Void)
}
fn pl_get_bust_scale(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PlayerState>(this)?.engine.physics.bustScale))
}
fn pl_set_bust_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_f64(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.engine.physics.bustScale = v;
    Ok(Value::Void)
}
fn pl_get_hair_scale(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PlayerState>(this)?.engine.physics.hairScale))
}
fn pl_set_hair_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_f64(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.engine.physics.hairScale = v;
    Ok(Value::Void)
}
fn pl_get_parts_scale(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PlayerState>(this)?.engine.physics.partsScale))
}
fn pl_set_parts_scale(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_f64(args, 0);
    vm.native_state_mut::<PlayerState>(this)?.engine.physics.partsScale = v;
    Ok(Value::Void)
}
fn pl_get_outline(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn pl_set_outline(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn pl_get_tags(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(vm.native_state::<PlayerState>(this)?.tags.clone())
}
fn pl_set_tags(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().cloned().unwrap_or(Value::Void);
    vm.native_state_mut::<PlayerState>(this)?.tags = v;
    Ok(Value::Void)
}

fn tween_to_array(vm: &mut Vm, tw: &EmoteTween) -> Value {
    tjs2::new_array(
        vm,
        vec![
            Value::Real(tw.from),
            Value::Real(tw.to),
            Value::Real(tw.start),
            Value::Real(tw.duration),
            Value::Real(tw.easing),
        ],
    )
}

fn variables_to_array(vm: &mut Vm, vars: &std::collections::HashMap<String, f32>) -> Value {
    let mut items = Vec::with_capacity(vars.len());
    let mut keys: Vec<&String> = vars.keys().collect();
    keys.sort();
    for k in keys {
        let pair = tjs2::new_array(vm, vec![Value::string(k.clone()), Value::Real(vars[k] as f64)]);
        items.push(pair);
    }
    tjs2::new_array(vm, items)
}

fn pl_serialize(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<PlayerState>(this)?;
    let control = st.engine.capture_controls();
    let transitions: Vec<f64> = {
        let mut out = Vec::new();
        let tweens = [
            &st.coord_x, &st.coord_y, &st.rotation, &st.scale, &st.scale_y,
            &st.forces[0][0], &st.forces[0][1], &st.forces[1][0], &st.forces[1][1],
            &st.forces[2][0], &st.forces[2][1],
        ];
        for tw in tweens {
            out.extend_from_slice(&[tw.from, tw.to, tw.start, tw.duration, tw.easing]);
        }
        out
    };
    let (cx, cy, ang, zx, zy) = (
        st.curr_coord_x, st.curr_coord_y, st.curr_angle, st.curr_zx, st.curr_zy,
    );
    let control_tick = control.tick;
    let control_vars = control.variables.clone();
    let control_tweens: Vec<(String, EmoteTween)> =
        control.tweens.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let control_timelines: Vec<(String, i32, f64, EmoteTween, bool, Vec<(String, f32)>)> = control
        .timelines
        .iter()
        .map(|p| {
            (
                p.label.clone(),
                p.flags,
                p.start_tick,
                p.blend,
                p.stop_when_blended,
                p.initial_variables.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            )
        })
        .collect();
    let dict = tjs2::new_dictionary(vm);
    let _ = vm.set_prop_value(&dict, "currCoordx", Value::Real(cx));
    let _ = vm.set_prop_value(&dict, "currCoordy", Value::Real(cy));
    let _ = vm.set_prop_value(&dict, "currCoordz", Value::Real(0.0));
    let _ = vm.set_prop_value(&dict, "currAngle", Value::Real(ang));
    let _ = vm.set_prop_value(&dict, "currZx", Value::Real(zx));
    let _ = vm.set_prop_value(&dict, "currZy", Value::Real(zy));
    let vars_arr = variables_to_array(vm, &control_vars);
    let mut tween_pairs = Vec::new();
    for (k, tw) in &control_tweens {
        let arr = tween_to_array(vm, tw);
        tween_pairs.push(tjs2::new_array(vm, vec![Value::string(k.clone()), arr]));
    }
    let tweens_arr = tjs2::new_array(vm, tween_pairs);
    let mut tl_items = Vec::new();
    for (label, flags, start, blend, stop, initial) in &control_timelines {
        let mut init_pairs = Vec::with_capacity(initial.len());
        for (k, v) in initial {
            init_pairs.push(tjs2::new_array(
                vm,
                vec![Value::string(k.clone()), Value::Real(*v as f64)],
            ));
        }
        let pair_arr = tjs2::new_array(vm, init_pairs);
        let blend_arr = tween_to_array(vm, blend);
        let item = tjs2::new_array(vm, vec![
            Value::string(label.clone()),
            Value::Integer(*flags as i64),
            Value::Real(*start),
            blend_arr,
            Value::Integer(if *stop { 1 } else { 0 }),
            pair_arr,
        ]);
        tl_items.push(item);
    }
    let timelines_arr = tjs2::new_array(vm, tl_items);
    let control_state = tjs2::new_array(vm, vec![Value::Real(control_tick), vars_arr, tweens_arr, timelines_arr]);
    let _ = vm.set_prop_value(&dict, "controlState", control_state);
    let transitions_arr = tjs2::new_array(vm, transitions.into_iter().map(Value::Real).collect());
    let _ = vm.set_prop_value(&dict, "transitions", transitions_arr);
    Ok(dict)
}

fn read_tween(vm: &mut Vm, v: &Value) -> Option<EmoteTween> {
    let id = v.as_object()?;
    let items = vm.array_items(id)?;
    if items.len() != 5 {
        return None;
    }
    let mut f = [0.0f64; 5];
    for i in 0..5 {
        f[i] = tjs2::ops::to_real(&items[i]);
        if !f[i].is_finite() {
            return None;
        }
    }
    Some(EmoteTween {
        from: f[0],
        to: f[1],
        start: f[2],
        duration: f[3].max(0.0),
        easing: f[4],
    })
}

fn pl_unserialize(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(dict) = args.first().cloned() else {
        return Ok(Value::Void);
    };
    if dict.as_object().is_none() {
        return Ok(Value::Void);
    }
    let get_num = |vm: &mut Vm, name: &str| -> Option<f64> {
        let v = vm.get_prop_value(&dict, name).unwrap_or(Value::Void);
        if v.is_void() {
            None
        } else {
            let r = tjs2::ops::to_real(&v);
            if r.is_finite() { Some(r) } else { None }
        }
    };
    let cx = get_num(vm, "currCoordx");
    let cy = get_num(vm, "currCoordy");
    let _cz = get_num(vm, "currCoordz");
    let ang = get_num(vm, "currAngle");
    let zx = get_num(vm, "currZx");
    let zy = get_num(vm, "currZy");
    let control_val = vm.get_prop_value(&dict, "controlState").unwrap_or(Value::Void);
    // restore control state
    let mut restored: Option<emote::runtime::EmoteControlState> = None;
    if let Some(cid) = control_val.as_object() {
        if let Some(state_items) = vm.array_items(cid) {
            if state_items.len() == 4 {
                let tick = tjs2::ops::to_real(&state_items[0]);
                if tick.is_finite() && tick >= 0.0 {
                    let mut state = emote::runtime::EmoteControlState::default();
                    state.tick = tick;
                    if let Some(vid) = state_items[1].as_object() {
                        if let Some(pairs) = vm.array_items(vid) {
                            for pair in pairs {
                                if let Some(pid) = pair.as_object() {
                                    if let Some(items) = vm.array_items(pid) {
                                        if items.len() == 2 {
                                            state.variables.insert(
                                                tjs2::ops::to_string(&items[0]),
                                                tjs2::ops::to_real(&items[1]) as f32,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(tid) = state_items[2].as_object() {
                        if let Some(pairs) = vm.array_items(tid) {
                            for pair in pairs {
                                if let Some(pid) = pair.as_object() {
                                    if let Some(items) = vm.array_items(pid) {
                                        if items.len() == 2 {
                                            if let Some(tw) = read_tween(vm, &items[1]) {
                                                state.tweens.insert(tjs2::ops::to_string(&items[0]), tw);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(tid) = state_items[3].as_object() {
                        if let Some(items6) = vm.array_items(tid) {
                            for item in items6 {
                                if let Some(iid) = item.as_object() {
                                    if let Some(fields) = vm.array_items(iid) {
                                        if fields.len() == 6 {
                                            let mut p = emote::runtime::EmoteTimelinePlaybackState::default();
                                            p.label = tjs2::ops::to_string(&fields[0]);
                                            p.flags = tjs2::ops::to_integer(&fields[1]) as i32;
                                            p.start_tick = tjs2::ops::to_real(&fields[2]);
                                            p.blend = read_tween(vm, &fields[3]).unwrap_or_default();
                                            p.stop_when_blended = tjs2::ops::to_integer(&fields[4]) != 0;
                                            if let Some(vid) = fields[5].as_object() {
                                                if let Some(pairs) = vm.array_items(vid) {
                                                    for pair in pairs {
                                                        if let Some(pid) = pair.as_object() {
                                                            if let Some(kv) = vm.array_items(pid) {
                                                                if kv.len() == 2 {
                                                                    p.initial_variables.insert(
                                                                        tjs2::ops::to_string(&kv[0]),
                                                                        tjs2::ops::to_real(&kv[1]) as f32,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            state.timelines.push(p);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    restored = Some(state);
                }
            }
        }
    }
    let transitions_val = vm.get_prop_value(&dict, "transitions").unwrap_or(Value::Void);
    let mut tween_fields: Vec<EmoteTween> = Vec::new();
    if let Some(tid) = transitions_val.as_object() {
        if let Some(items) = vm.array_items(tid) {
            let needed = 11 * 5;
            if items.len() >= needed {
                for t in 0..11 {
                    let base = t * 5;
                    let f = [
                        tjs2::ops::to_real(&items[base]),
                        tjs2::ops::to_real(&items[base + 1]),
                        tjs2::ops::to_real(&items[base + 2]),
                        tjs2::ops::to_real(&items[base + 3]),
                        tjs2::ops::to_real(&items[base + 4]),
                    ];
                    if f.iter().all(|v| v.is_finite()) {
                        tween_fields.push(EmoteTween {
                            from: f[0],
                            to: f[1],
                            start: f[2],
                            duration: f[3].max(0.0),
                            easing: f[4],
                        });
                    }
                }
            }
        }
    }
    let st = vm.native_state_mut::<PlayerState>(this)?;
    if let Some(v) = cx { st.curr_coord_x = v; }
    if let Some(v) = cy { st.curr_coord_y = v; }
    if let Some(v) = ang { st.curr_angle = v; }
    if let Some(v) = zx { st.curr_zx = v; }
    if let Some(v) = zy { st.curr_zy = v; }
    if let Some(state) = restored {
        st.engine.restore_controls(&state);
    }
    let tick = st.engine.control_tick;
    let (cx, cy, ang, zx, zy) = (
        st.curr_coord_x, st.curr_coord_y, st.curr_angle, st.curr_zx, st.curr_zy,
    );
    st.coord_x.set(cx, cx, tick, 0.0, 0.0);
    st.coord_y.set(cy, cy, tick, 0.0, 0.0);
    st.rotation.set(ang, ang, tick, 0.0, 0.0);
    st.scale.set(zx, zx, tick, 0.0, 0.0);
    st.scale_y.set(zy, zy, tick, 0.0, 0.0);
    if tween_fields.len() == 11 {
        st.coord_x = tween_fields[0];
        st.coord_y = tween_fields[1];
        st.rotation = tween_fields[2];
        st.scale = tween_fields[3];
        st.scale_y = tween_fields[4];
        for i in 0..3 {
            st.forces[i][0] = tween_fields[5 + i * 2];
            st.forces[i][1] = tween_fields[6 + i * 2];
        }
    }
    Ok(Value::Void)
}

macro_rules! prop_accessors {
    ($($g:ident, $s:ident => $get:ident, $set:ident);* $(;)?) => {
        $(
            fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> { $get(vm, this, &[]) }
            fn $s(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> { $set(vm, this, &[v]).map(|_| ()) }
        )*
    };
}
prop_accessors! {
    g_animating, s_animating => pl_get_animating, pl_set_animating;
    g_playing, s_playing => pl_get_playing, pl_set_playing;
    g_allplaying, s_allplaying => pl_get_allplaying, pl_set_allplaying;
    g_loop_time, s_loop_time => pl_get_loop_time, pl_set_loop_time;
    g_tick_count, s_tick_count => pl_get_tick_count, pl_set_tick_count;
    g_speed, s_speed => pl_get_speed, pl_set_speed;
    g_bust_scale, s_bust_scale => pl_get_bust_scale, pl_set_bust_scale;
    g_hair_scale, s_hair_scale => pl_get_hair_scale, pl_set_hair_scale;
    g_parts_scale, s_parts_scale => pl_get_parts_scale, pl_set_parts_scale;
    g_outline, s_outline => pl_get_outline, pl_set_outline;
    g_motion_key, s_motion_key => pl_get_motion_key, pl_set_motion_key;
    g_motion, s_motion => pl_get_motion, pl_set_motion;
    g_chara, s_chara => pl_get_chara, pl_set_chara;
    g_variable_keys, s_variable_keys => pl_get_variable_keys, pl_set_variable_keys;
    g_tags, s_tags => pl_get_tags, pl_set_tags;
    g_use_d3d, s_use_d3d => pl_get_use_d3d, pl_set_use_d3d;
}

// ---- Player member table --------------------------------------------------

static PLAYER_DEFS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "finalize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(tjs2::native::empty_finalize) },
    NativeMemberDef { name: "serialize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_serialize) },
    NativeMemberDef { name: "unserialize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_unserialize) },
    NativeMemberDef { name: "play", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_play) },
    NativeMemberDef { name: "initPhysics", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_init_physics) },
    NativeMemberDef { name: "clear", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_clear) },
    NativeMemberDef { name: "progress", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_progress) },
    NativeMemberDef { name: "draw", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_draw) },
    NativeMemberDef { name: "assign", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_assign) },
    NativeMemberDef { name: "setCoord", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_coord) },
    NativeMemberDef { name: "setScale", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_scale) },
    NativeMemberDef { name: "setRotate", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_rotate) },
    NativeMemberDef { name: "setColor", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_color) },
    NativeMemberDef { name: "setVariable", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_variable) },
    NativeMemberDef { name: "getVariable", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_variable) },
    NativeMemberDef { name: "setOuterForce", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_outer_force) },
    NativeMemberDef { name: "setDrawAffineTranslateMatrix", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_draw_affine) },
    NativeMemberDef { name: "setCameraOffset", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_camera_offset) },
    NativeMemberDef { name: "startWind", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_start_wind) },
    NativeMemberDef { name: "stopWind", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_stop_wind) },
    NativeMemberDef { name: "contains", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_contains) },
    NativeMemberDef { name: "hitTest", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_hit_test) },
    NativeMemberDef { name: "skip", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_skip) },
    NativeMemberDef { name: "skipToSync", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_skip_to_sync) },
    NativeMemberDef { name: "stop", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_stop) },
    NativeMemberDef { name: "pass", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_pass) },
    NativeMemberDef { name: "playTimeline", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_play_timeline) },
    NativeMemberDef { name: "stopTimeline", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_stop_timeline) },
    NativeMemberDef { name: "getTimelinePlaying", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_timeline_playing) },
    NativeMemberDef { name: "getLoopTimeline", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_loop_timeline) },
    NativeMemberDef { name: "getTimelineTotalFrameCount", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_timeline_total) },
    NativeMemberDef { name: "getMainTimelineLabelList", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_main_timeline_labels) },
    NativeMemberDef { name: "getDiffTimelineLabelList", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_diff_timeline_labels) },
    NativeMemberDef { name: "setTimelineBlendRatio", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_timeline_blend) },
    NativeMemberDef { name: "fadeInTimeline", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_fade_in_timeline) },
    NativeMemberDef { name: "fadeOutTimeline", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_fade_out_timeline) },
    NativeMemberDef { name: "getPlayingTimelineInfoList", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_playing_timeline_info) },
    NativeMemberDef { name: "getVariableFrameList", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_variable_frame_list) },
    NativeMemberDef { name: "getCommandList", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_command_list) },
    NativeMemberDef { name: "getLayerGetter", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_layer_getter) },
    NativeMemberDef { name: "getLayerMotion", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_get_layer_motion) },
    NativeMemberDef { name: "setFlip", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_flip) },
    NativeMemberDef { name: "setSlant", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_slant) },
    NativeMemberDef { name: "setZoom", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(pl_set_zoom) },
    NativeMemberDef { name: "animating", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_animating), set: Some(s_animating) } },
    NativeMemberDef { name: "playing", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_playing), set: Some(s_playing) } },
    NativeMemberDef { name: "allplaying", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_allplaying), set: Some(s_allplaying) } },
    NativeMemberDef { name: "loopTime", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_loop_time), set: Some(s_loop_time) } },
    NativeMemberDef { name: "tickCount", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_tick_count), set: Some(s_tick_count) } },
    NativeMemberDef { name: "speed", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_speed), set: Some(s_speed) } },
    NativeMemberDef { name: "bustScale", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_bust_scale), set: Some(s_bust_scale) } },
    NativeMemberDef { name: "hairScale", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_hair_scale), set: Some(s_hair_scale) } },
    NativeMemberDef { name: "partsScale", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_parts_scale), set: Some(s_parts_scale) } },
    NativeMemberDef { name: "outline", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_outline), set: Some(s_outline) } },
    NativeMemberDef { name: "motionKey", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_motion_key), set: Some(s_motion_key) } },
    NativeMemberDef { name: "motion", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_motion), set: Some(s_motion) } },
    NativeMemberDef { name: "chara", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_chara), set: Some(s_chara) } },
    NativeMemberDef { name: "variableKeys", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_variable_keys), set: Some(s_variable_keys) } },
    NativeMemberDef { name: "tags", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_tags), set: Some(s_tags) } },
    NativeMemberDef { name: "useD3D", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(g_use_d3d), set: Some(s_use_d3d) } },
    NativeMemberDef { name: "TimelinePlayFlagParallel", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(motion_const_one), set: None } },
    NativeMemberDef { name: "TimelinePlayFlagDifference", flags: MemberFlags::STATIC, kind: NativeMemberKind::Property { get: Some(motion_const_two), set: None } },
];

static EMOTE_PLAYER_CLASS: NativeClassDef = NativeClassDef {
    name: "EmotePlayer",
    base: None,
    make_state: Some(|| Box::new(PlayerState::new(false))),
    construct: Some(emote_player_construct),
    finalize: None,
    ops: &tjs2::ClassOps::EMPTY,
    members: PLAYER_DEFS,
};

static PLAYER_CLASS: NativeClassDef = NativeClassDef {
    name: "Player",
    base: Some(&EMOTE_PLAYER_CLASS),
    make_state: Some(|| Box::new(PlayerState::new(true))),
    construct: Some(player_construct),
    finalize: None,
    ops: &tjs2::ClassOps::EMPTY,
    members: PLAYER_DEFS,
};

// ---------------------------------------------------------------------------
// Motion.SeparateLayerAdaptor / Motion.D3DAdaptor
// ---------------------------------------------------------------------------

struct LayerAdaptorState {
    layer: Option<ObjId>,
    target: Option<ObjId>,
    absolute: i64,
    parent: Value,
}
impl Default for LayerAdaptorState {
    fn default() -> Self {
        LayerAdaptorState {
            layer: None,
            target: None,
            absolute: 0,
            parent: Value::Void,
        }
    }
}
impl tjs2::NativeState for LayerAdaptorState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.layer {
            out.push(id);
        }
        if let Some(id) = self.target {
            out.push(id);
        }
        if let Value::Object(id) = self.parent {
            out.push(id);
        }
    }
}
fn sla_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("sla_construct", args);
    let target = args.first().and_then(|v| v.as_object());
    let Some(target_id) = target else {
        return Err(TjsThrow::error("please specify a layer"));
    };
    let (tw, th) = {
        let st = vm.native_state::<LayerState>(target_id)?;
        (st.width, st.height)
    };
    let layer_cls = vm.get_global("Layer");
    let new_layer = vm.new_value(layer_cls, vec![Value::Null, Value::Object(target_id)])?;
    let lid = new_layer
        .as_object()
        .ok_or_else(|| TjsThrow::error("failed to create layer"))?;
    {
        let lst = vm.native_state_mut::<LayerState>(lid)?;
        lst.width = tw;
        lst.height = th;
        lst.image_width = tw;
        lst.image_height = th;
        lst.resize_image(tw, th);
        lst.visible = true;
        lst.layer_type = 2; // ltAlpha
        lst.hit_type = 1; // htProvince
        lst.touch_image();
    }
    if debug_emote_enabled() {
        let (n, w, h) = {
            let t = vm.native_state::<LayerState>(target_id)?;
            (t.name.clone(), t.width, t.height)
        };
        eprintln!("[emote] sla_construct target id={} name={:?} {}x{} -> layer {}", target_id.index(), n, w, h, lid.index());
    }
    let st = vm.native_state_mut::<LayerAdaptorState>(this)?;
    st.layer = Some(lid);
    st.target = Some(target_id);
    Ok(Value::Void)
}
fn sla_assign(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let dst_layer = vm.native_state::<LayerAdaptorState>(this)?.layer;
    let Some(dst_id) = dst_layer else {
        return Ok(Value::Void);
    };
    let src_id = match args.first() {
        Some(v) => {
            let Some(id) = v.as_object() else {
                return Ok(Value::Void);
            };
            if let Ok(ad) = vm.native_state::<LayerAdaptorState>(id) {
                match ad.layer {
                    Some(l) => l,
                    None => return Ok(Value::Void),
                }
            } else if vm.native_state::<LayerState>(id).is_ok() {
                id
            } else {
                return Ok(Value::Void);
            }
        }
        None => return Ok(Value::Void),
    };
    if src_id == dst_id {
        return Ok(Value::Void);
    }
    // The source layer may hold a GPU-published frame whose bitmap is stale;
    // flush it before copying pixels to the destination layer.
    krkr_core::render::wgpu_layers::sync_published_layer_pixels(vm, src_id);
    let (w, h) = {
        let s = vm.native_state::<LayerState>(src_id)?;
        (s.width, s.height)
    };
    if w <= 0 || h <= 0 {
        return Ok(Value::Void);
    }
    // Move dst pixel buffer aside to copy without holding two borrows on `vm`.
    let mut pixels = {
        let d = vm.native_state_mut::<LayerState>(dst_id)?;
        std::mem::take(&mut d.pixels)
    };
    {
        let src = vm.native_state::<LayerState>(src_id)?;
        let need = (w as usize) * (h as usize) * 4;
        if pixels.len() != need {
            pixels = vec![0u8; need];
        }
        let src_w = src.image_width.max(0) as usize;
        let n = (w as usize) * 4;
        for y in 0..h as usize {
            let sp = y * src_w * 4;
            let dp = y * (w as usize) * 4;
            if sp + n <= src.pixels.len() && dp + n <= pixels.len() {
                pixels[dp..dp + n].copy_from_slice(&src.pixels[sp..sp + n]);
            }
        }
    }
    let d = vm.native_state_mut::<LayerState>(dst_id)?;
    d.width = w;
    d.height = h;
    d.image_width = w;
    d.image_height = h;
    d.pixels = pixels;
    let src_meta = {
        let s = vm.native_state::<LayerState>(src_id)?;
        (s.visible, s.opacity, s.left, s.top, s.layer_type)
    };
    let d = vm.native_state_mut::<LayerState>(dst_id)?;
    d.visible = src_meta.0;
    d.opacity = src_meta.1;
    d.left = src_meta.2;
    d.top = src_meta.3;
    d.layer_type = src_meta.4;
    d.touch_image();
    if let Some(hh) = host_handle(vm) {
        hh.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}
fn sla_finalize(vm: &mut Vm, this: ObjId) {
    let (layer, target) = match vm.native_state::<LayerAdaptorState>(this) {
        Ok(st) => (st.layer, st.target),
        Err(_) => return,
    };
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state_mut::<LayerState>(lid) {
            lst.pixels.fill(0);
            lst.visible = false;
            lst.touch_image();
        }
        if let Some(pid) = target {
            if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
                pst.children.retain(|c| *c != lid);
            }
        }
        if let Some(h) = host_handle(vm) {
            let mut hb = h.borrow_mut();
            hb.layers.retain(|l| *l != lid);
            hb.need_render = true;
        }
    }
    if let Ok(st) = vm.native_state_mut::<LayerAdaptorState>(this) {
        st.layer = None;
    }
}

fn sla_clear(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (layer, target) = {
        let st = vm.native_state::<LayerAdaptorState>(this)?;
        (st.layer, st.target)
    };
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state_mut::<LayerState>(lid) {
            lst.pixels.fill(0);
            lst.visible = false;
            lst.touch_image();
        }
        if let Some(pid) = target {
            if let Ok(pst) = vm.native_state_mut::<LayerState>(pid) {
                pst.children.retain(|c| *c != lid);
            }
        }
        if let Some(h) = host_handle(vm) {
            let mut hb = h.borrow_mut();
            hb.layers.retain(|l| *l != lid);
            hb.need_render = true;
        }
    }
    if let Ok(st) = vm.native_state_mut::<LayerAdaptorState>(this) {
        st.layer = None;
    }
    Ok(Value::Void)
}
fn sla_get_absolute(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let layer = vm.native_state::<LayerAdaptorState>(this)?.layer;
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state::<LayerState>(lid) {
            if let Some(pid) = lst.parent {
                if let Ok(pst) = vm.native_state::<LayerState>(pid) {
                    if pst.absolute_order_mode {
                        return Ok(Value::Integer(lst.absolute_order_index));
                    }
                    if let Some(pos) = pst.children.iter().position(|x| *x == lid) {
                        return Ok(Value::Integer(pos as i64));
                    }
                }
            }
        }
    }
    Ok(Value::Integer(0))
}
fn sla_set_absolute(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_i64(args, 0);
    let layer = vm.native_state::<LayerAdaptorState>(this)?.layer;
    if let Some(lid) = layer {
        krkr_core::classes::layer_core::set_layer_absolute_index(vm, lid, v)?;
    }
    if let Ok(st) = vm.native_state_mut::<LayerAdaptorState>(this) {
        st.absolute = v;
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}
fn sla_get_is_primary(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let layer = vm.native_state::<LayerAdaptorState>(this)?.layer;
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state::<LayerState>(lid) {
            return Ok(Value::bool(lst.is_primary));
        }
    }
    Ok(Value::bool(false))
}
fn sla_set_is_primary(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn sla_get_parent(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let layer = vm.native_state::<LayerAdaptorState>(this)?.layer;
    if let Some(lid) = layer {
        if let Ok(lst) = vm.native_state::<LayerState>(lid) {
            if let Some(pid) = lst.parent {
                return Ok(Value::Object(pid));
            }
        }
    }
    Ok(Value::Void)
}
fn sla_set_parent(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn w_sla_get_absolute(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> { sla_get_absolute(vm, this, &[]) }
fn w_sla_set_absolute(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> { sla_set_absolute(vm, this, &[v]).map(|_| ()) }
fn w_sla_get_is_primary(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> { sla_get_is_primary(vm, this, &[]) }
fn w_sla_set_is_primary(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> { sla_set_is_primary(vm, this, &[v]).map(|_| ()) }
fn w_sla_get_parent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> { sla_get_parent(vm, this, &[]) }
fn w_sla_set_parent(vm: &mut Vm, this: ObjId, v: Value) -> Result<(), TjsThrow> { sla_set_parent(vm, this, &[v]).map(|_| ()) }

native_class! {
    class SeparateLayerAdaptorClass: SEPARATE_LAYER_ADAPTOR_CLASS {
        name: "SeparateLayerAdaptor";
        state: LayerAdaptorState;
        construct: sla_construct;
        finalize: sla_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "assign" => sla_assign),
            (method "clear" => sla_clear),
            (getter "absolute" => w_sla_get_absolute),
            (setter "absolute" => w_sla_set_absolute),
            (getter "isPrimary" => w_sla_get_is_primary),
            (setter "isPrimary" => w_sla_set_is_primary),
            (getter "parent" => w_sla_get_parent),
            (setter "parent" => w_sla_set_parent),
        }
    }
}

#[derive(Default)]
struct D3DAdaptorState {
    width: i64,
    height: i64,
    org_x: i64,
    org_y: i64,
    clear_color: i64,
    canvas: Vec<u8>,
}
impl tjs2::NativeState for D3DAdaptorState {}
fn d3d_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("d3d_construct", args);
    let w = arg_i64(args, 1);
    let h = arg_i64(args, 2);
    let x = arg_i64(args, 3);
    let y = arg_i64(args, 4);
    let st = vm.native_state_mut::<D3DAdaptorState>(this)?;
    st.width = w;
    st.height = h;
    st.org_x = x;
    st.org_y = y;
    let need = (w.max(0) as usize)
        .saturating_mul(h.max(0) as usize)
        .saturating_mul(4);
    st.canvas.clear();
    st.canvas.resize(need, 0);
    Ok(Value::Void)
}
fn d3d_set_clear_color(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let c = arg_i64(args, 0);
    if let Ok(st) = vm.native_state_mut::<D3DAdaptorState>(this) {
        st.clear_color = c;
    }
    Ok(Value::Void)
}
fn d3d_capture(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    emote_trace("d3d_capture", args);
    if debug_emote_enabled() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        if n % 120 == 0 {
            eprintln!("[emote] d3d_capture n={}", n);
        }
    }
    let target_val = args.first().cloned().unwrap_or(Value::Void);
    let Some(lid) = resolve_layer(vm, &target_val) else {
        return Ok(Value::Void);
    };
    let (w, h, canvas) = {
        let ad = vm.native_state::<D3DAdaptorState>(this)?;
        (ad.width, ad.height, ad.canvas.clone())
    };
    if w <= 0 || h <= 0 {
        return Ok(Value::Void);
    }
    let copied = {
        let Ok(lst) = vm.native_state_mut::<LayerState>(lid) else {
            return Ok(Value::Void);
        };
        let src_w = w as usize;
        let src_h = h as usize;
        let dst_w = lst.image_width.max(0) as usize;
        let dst_h = lst.image_height.max(0) as usize;
        let mut copied = false;
        if dst_w == src_w && dst_h == src_h {
            let n = src_w * src_h * 4;
            if canvas.len() >= n && lst.pixels.len() >= n {
                lst.pixels[..n].copy_from_slice(&canvas[..n]);
                copied = true;
            }
        } else {
            let rows = src_h.min(dst_h);
            let cols = src_w.min(dst_w);
            for y in 0..rows {
                let si = y * src_w * 4;
                let di = y * dst_w * 4;
                let n = cols * 4;
                if si + n <= canvas.len() && di + n <= lst.pixels.len() {
                    lst.pixels[di..di + n].copy_from_slice(&canvas[si..si + n]);
                    copied = true;
                }
            }
        }
        if copied {
            lst.touch_image();
        }
        copied
    };
    if copied {
        if let Some(hh) = host_handle(vm) {
            hh.borrow_mut().need_render = true;
        }
    }
    Ok(Value::Void)
}
fn d3d_unload(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state_mut::<D3DAdaptorState>(this) {
        st.canvas.fill(0);
    }
    Ok(Value::Void)
}

native_class! {
    class D3DAdaptorClass: D3D_ADAPTOR_CLASS {
        name: "D3DAdaptor";
        state: D3DAdaptorState;
        construct: d3d_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "setClearColor" => d3d_set_clear_color),
            (method "captureCanvas" => d3d_capture),
            (method "unloadUnusedTextures" => d3d_unload),
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers for the DrawDeviceD3D plugin's D3DEmotePlayer
// ---------------------------------------------------------------------------

pub(crate) fn new_internal_emote_rm(vm: &mut Vm) -> Result<ObjId, TjsThrow> {
    vm.new_native_instance(&RESOURCE_MANAGER_CLASS, Box::new(ResourceManagerState::default()))
}

pub(crate) fn new_internal_emote_player(vm: &mut Vm, rm: ObjId) -> Result<ObjId, TjsThrow> {
    let id = vm.new_native_instance(&EMOTE_PLAYER_CLASS, Box::new(PlayerState::new(false)))?;
    vm.native_state_mut::<PlayerState>(id)?.rm = Some(rm);
    Ok(id)
}

#[derive(Clone, Copy)]
pub(crate) struct D3DPlayerHit {
    pub attach: Matrix4,
    pub width: f32,
    pub height: f32,
    pub animating: bool,
}

pub(crate) fn d3d_emote_prepare(
    vm: &mut Vm,
    core: ObjId,
    width: usize,
    height: usize,
    transform: Matrix4,
) -> Result<Option<(D3DPlayerHit, EmoteLimit)>, TjsThrow> {
    let mut st = vm.native_state_mut::<PlayerState>(core)?;
    if st.engine.main_file.is_none() || st.engine.main_motion.is_none() {
        return Ok(None);
    }
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let model = st.engine.main_file.clone().unwrap();
    let motion_key = st
        .engine
        .main_motion
        .as_ref()
        .map(|(f, i)| (f.uid(), *i));
    let tick = if model.variable_names.is_empty() {
        st.clock_passed
    } else {
        0.0
    };
    // Decouple pose updates from rendering: E-mote animation is authored at
    // ~60fps; at higher render rates reuse the last pose/mesh between updates.
    let vars_sig = if model.variable_names.is_empty() {
        0
    } else {
        st.engine.variables_signature()
    };
    let now = krkr_core::util::Instant::now();
    let approx_eq = |a: &Matrix4, b: &Matrix4| {
        a.m.iter()
            .zip(b.m.iter())
            .all(|(x, y)| (x - y).abs() <= 0.5)
    };
    if st.pose_cache_valid
        && st.pose_cache_motion == motion_key
        && approx_eq(&st.pose_cache_transform, &transform)
        && st.pose_cache_size == (width, height)
        && st.pose_cache_vars == vars_sig
        && (st.pose_cache_tick == tick
            || st
                .pose_cache_time
                .map(|t| now.duration_since(t).as_secs_f64() < 1.0 / 60.0)
                .unwrap_or(false))
    {
        if let Some(hit) = st.pose_cache_hit {
            let limit = st.limit;
            return Ok(Some((hit, limit)));
        }
    }
    st.width = width as i64;
    st.height = height as i64;
    st.limit.origin_x = 0.0;
    st.limit.origin_y = 0.0;
    st.limit.width = width as f32;
    st.limit.height = height as f32;
    st.limit.view_w = width as f32;
    st.limit.view_h = height as f32;
    st.limit.z_max = (st.engine.get_z_max() * 2.0).max(30.0);
    st.target_trans = transform;
    update_trans_mat(&mut st);
    let mut methods = vec![st.render_method.clone()];
    if model.is_mirror {
        methods[0].attachMat = emote_scale(&methods[0].attachMat, -1.0, 1.0, 1.0);
    }
    st.engine.progress(tick as f32, &methods, st.limit);
    record_hit_frame(&mut st);
    let hit = D3DPlayerHit {
        attach: st.render_method.attachMat,
        width: if st.limit.view_w > 0.0 { st.limit.view_w } else { st.limit.width },
        height: if st.limit.view_h > 0.0 { st.limit.view_h } else { st.limit.height },
        animating: player_animating_of(&st),
    };
    st.pose_cache_valid = true;
    st.pose_cache_tick = tick;
    st.pose_cache_transform = transform;
    st.pose_cache_size = (width, height);
    st.pose_cache_motion = motion_key;
    st.pose_cache_hit = Some(hit);
    st.pose_cache_time = Some(now);
    st.pose_cache_vars = vars_sig;
    let limit = st.limit;
    Ok(Some((hit, limit)))
}

pub(crate) fn d3d_emote_draw_host(
    vm: &mut Vm,
    core: ObjId,
    host: &mut dyn emote::runtime::EmoteRenderHost,
    limit: EmoteLimit,
    pool: &mut EmoteMaskPool,
) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<PlayerState>(core)?;
    st.engine.draw(host, TARGET_MAIN, limit, pool);
    Ok(())
}

pub(crate) fn d3d_emote_draw_direct(
    vm: &mut Vm,
    core: ObjId,
    out: &mut [u8],
    width: usize,
    height: usize,
    transform: Matrix4,
) -> Result<Option<D3DPlayerHit>, TjsThrow> {
    let Some((hit, limit)) = d3d_emote_prepare(vm, core, width, height, transform)? else {
        return Ok(None);
    };
    let mut host = SoftEmoteHost::new(width as i32, height as i32, out);
    let mut pool = EmoteMaskPool::default();
    d3d_emote_draw_host(vm, core, &mut host, limit, &mut pool)?;
    Ok(Some(hit))
}

pub(crate) fn d3d_emote_hit(
    vm: &mut Vm,
    core: ObjId,
    hit: &D3DPlayerHit,
    label: Option<&str>,
    x: f32,
    y: f32,
    local: bool,
) -> bool {
    if hit.width <= 0.0 || hit.height <= 0.0 {
        return false;
    }
    let (nx, ny) = if local {
        let clip = hit.attach.mul_vec4(&Vector4 { x, y, z: 0.0, w: 1.0 });
        (clip.x, -clip.y)
    } else {
        (x * 2.0 / hit.width - 1.0, y * 2.0 / hit.height - 1.0)
    };
    if !nx.is_finite() || !ny.is_finite() || nx < -1.0 || nx >= 1.0 || ny < -1.0 || ny >= 1.0 {
        return false;
    }
    let Ok(st) = vm.native_state_mut::<PlayerState>(core) else {
        return false;
    };
    st.engine.hit_contains(0, nx, ny, label)
}

fn register_emote(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&MOTION_CLASS)?;
    ctx.register_nested_native_class("Motion", "ResourceManager", &RESOURCE_MANAGER_CLASS)?;
    ctx.register_nested_native_class("Motion", "EmotePlayer", &EMOTE_PLAYER_CLASS)?;
    ctx.register_nested_native_class("Motion", "Player", &PLAYER_CLASS)?;
    ctx.register_nested_native_class("Motion", "SeparateLayerAdaptor", &SEPARATE_LAYER_ADAPTOR_CLASS)?;
    ctx.register_nested_native_class("Motion", "D3DAdaptor", &D3D_ADAPTOR_CLASS)?;
    Ok(())
}

pub static EMOTEPLAYER_PLUGIN: PluginDef = PluginDef {
    name: "emoteplayer.dll",
    register: register_emote,
    unregister: None,
};
fn register_motion_player(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    // Reference motionPlayer.cpp: ncbAutoRegister::LoadModule("emoteplayer.dll")
    krkr_core::main::plugin::link_plugin(ctx.vm(), "emoteplayer.dll")?;
    Ok(())
}

pub static MOTIONPLAYER_PLUGIN: PluginDef = PluginDef {
    name: "motionplayer.dll",
    register: register_motion_player,
    unregister: None,
};
pub static MOTIONPLAYER_NOD3D_PLUGIN: PluginDef = PluginDef {
    name: "motionplayer_nod3d.dll",
    register: register_motion_player,
    unregister: None,
};
