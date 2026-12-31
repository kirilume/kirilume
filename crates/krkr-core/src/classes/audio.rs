//! WaveSoundBuffer, PhaseVocoder, CDDASoundBuffer and MIDISoundBuffer native
//! classes (real PCM playback via the software mixer in `audio_engine`).

use std::sync::Arc;

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::media::audio_engine::Voice;
use crate::classes::layer_methods::arg_real;
use crate::classes::window::make_event;
use crate::main::host::{arg, arg_i64, arg_str, host_handle};

const BEAT_MS: i64 = 60;
const WAVE_FLAG_COUNT: usize = 16;
const WAVE_FLAG_MAX: i64 = 9999;

#[derive(Clone)]
pub struct FadeState {
    pub target: i64,
    pub delta: i64,
    pub count: i64,
    pub blank_left: i64,
    pub next_beat: i64,
}

pub type PendingPcmSlot =
    Arc<std::sync::Mutex<Option<Result<crate::media::audio::Pcm16Buffer, String>>>>;

#[derive(Clone)]
pub struct WaveSoundBufferState {
    pub action_owner: Value,
    pub status: String,
    pub storage: String,
    pub opened: bool,
    pub pcm: Option<Arc<Vec<i16>>>,
    /// Background decode in progress for compressed audio (open returns
    /// immediately; the PCM is installed by poll_audio once ready).
    pub pending_pcm: Option<PendingPcmSlot>,
    pub pending_play: bool,
    pub channels: i64,
    pub src_sample_rate: i64,
    pub total_frames: i64,
    pub voice_id: Option<u64>,
    pub paused: bool,
    pub looping: bool,
    pub volume: i64,
    pub volume2: i64,
    pub pan: i64,
    pub pos_x: f64,
    pub pos_y: f64,
    pub pos_z: f64,
    pub frequency: i64,
    pub bits: i64,
    pub labels: Vec<(String, i64)>,
    pub loop_start: i64,
    pub loop_end: i64,
    pub sample_position: i64,
    pub last_sample_position: i64,
    pub fade: Option<FadeState>,
    pub flags_obj: Option<ObjId>,
    pub flags: [i64; WAVE_FLAG_COUNT],
    pub use_vis_buffer: bool,
    pub filters: Option<ObjId>,
}

impl Default for ValueDefault {
    fn default() -> Self {
        ValueDefault
    }
}
pub struct ValueDefault;

impl Default for WaveSoundBufferState {
    fn default() -> Self {
        wsb_default_state()
    }
}

fn wsb_default_state() -> WaveSoundBufferState {
    WaveSoundBufferState {
        action_owner: Value::Void,
        status: "unload".to_string(),
        storage: String::new(),
        opened: false,
        pcm: None,
        pending_pcm: None,
        pending_play: false,
        channels: 2,
        src_sample_rate: 44100,
        total_frames: 0,
        voice_id: None,
        paused: false,
        looping: false,
        volume: 100000,
        volume2: 100000,
        pan: 0,
        pos_x: 0.0,
        pos_y: 0.0,
        pos_z: 0.0,
        frequency: 44100,
        bits: 16,
        labels: Vec::new(),
        loop_start: 0,
        loop_end: 0,
        sample_position: 0,
        last_sample_position: 0,
        fade: None,
        flags_obj: None,
        flags: [0; WAVE_FLAG_COUNT],
        use_vis_buffer: false,
        filters: None,
    }
}

// ---------------------------------------------------------------------------
// Event dispatch
// ---------------------------------------------------------------------------

fn dispatch_owner_event(
    vm: &mut Vm,
    this: ObjId,
    owner: &Value,
    event: &str,
    fields: &[(&str, Value)],
) -> Result<(), TjsThrow> {
    if let Value::Object(oid) = owner {
        let oid = *oid;
        if vm.arena.get(oid).is_none() {
            return Ok(());
        }
        let ev = make_event(vm, event, this, fields);
        let _ = vm.invoke_member(oid, "action", vec![ev]);
    }
    Ok(())
}

fn wsb_set_status(vm: &mut Vm, this: ObjId, new_status: &str) -> Result<(), TjsThrow> {
    let cur = vm.native_state::<WaveSoundBufferState>(this)?.status.clone();
    if cur == new_status {
        return Ok(());
    }
    vm.native_state_mut::<WaveSoundBufferState>(this)?.status = new_status.to_string();
    // Post the event to the buffer object itself (TJS scripts override
    // onStatusChanged); this also handles the base event dispatch.
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(
            Value::Object(this),
            "onStatusChanged",
            vec![Value::string(new_status)],
        )?;
    }
    Ok(())
}

fn wsb_fire_fade_completed(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(Value::Object(this), "onFadeCompleted", Vec::new())?;
    }
    Ok(())
}

fn wsb_fire_label(vm: &mut Vm, this: ObjId, name: &str) -> Result<(), TjsThrow> {
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(
            Value::Object(this),
            "onLabel",
            vec![Value::string(name)],
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// WaveSoundBuffer
// ---------------------------------------------------------------------------

impl tjs2::NativeState for WaveSoundBufferState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = &self.action_owner {
            out.push(*id);
        }
        if let Some(id) = self.flags_obj {
            out.push(id);
        }
        if let Some(id) = self.filters {
            out.push(id);
        }
    }
}

impl tjs2::NativeState for WaveFlagsState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.buffer {
            out.push(id);
        }
    }
}

impl tjs2::NativeState for CddaState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = &self.action_owner {
            out.push(*id);
        }
    }
}

impl tjs2::NativeState for MidiState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Value::Object(id) = &self.cdda.action_owner {
            out.push(*id);
        }
    }
}

impl tjs2::NativeState for PhaseVocoderState {}

fn effective_volume(st: &WaveSoundBufferState) -> f32 {
    (st.volume as f32 / 100000.0) * (st.volume2 as f32 / 100000.0)
}

fn push_voice_params(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let (vid, vol, pan, looping, loop_start, loop_end, paused, rate) = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        (
            st.voice_id,
            effective_volume(st),
            st.pan as f32 / 100000.0,
            st.looping,
            st.loop_start as f64,
            st.loop_end as f64,
            st.paused,
            if st.src_sample_rate > 0 {
                st.frequency as f32 / st.src_sample_rate as f32
            } else {
                1.0
            },
        )
    };
    if let Some(id) = vid {
        if let Some(h) = host_handle(vm) {
            h.borrow().audio.with_voice(id, |v| {
                v.volume = vol;
                v.pan = pan;
                v.looping = looping;
                v.loop_start = loop_start;
                v.loop_end = loop_end;
                v.paused = paused;
                v.rate = rate;
            });
        }
    }
    Ok(())
}

fn wsb_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let owner = arg(args, 0);
    {
        let mut st = wsb_default_state();
        st.action_owner = owner;
        if let Ok(slot) = vm.native_state_mut::<WaveSoundBufferState>(this) {
            *slot = st;
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        if !hb.sound_buffers.contains(&this) {
            hb.sound_buffers.push(this);
        }
    }
    Ok(Value::Void)
}

fn parse_sli(text: &str) -> (Vec<(String, i64)>, Option<i64>, Option<i64>) {
    let mut labels = Vec::new();
    let mut loop_start = None;
    let mut loop_end = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let mut it = line.split_whitespace();
        let Some(tag) = it.next() else { continue };
        let tag_l = tag.to_lowercase();
        if tag_l == "@loopstart" || tag_l == "loopstart" {
            if let Some(v) = it.next().and_then(|s| s.parse::<i64>().ok()) {
                loop_start = Some(v);
            }
        } else if tag_l == "@loopend" || tag_l == "loopend" {
            if let Some(v) = it.next().and_then(|s| s.parse::<i64>().ok()) {
                loop_end = Some(v);
            }
        } else if tag_l == "@label" || tag_l == "label" {
            if let Some(name) = it.next() {
                if let Some(pos) = it.next().and_then(|s| s.parse::<i64>().ok()) {
                    labels.push((name.to_string(), pos));
                }
            }
        }
    }
    (labels, loop_start, loop_end)
}

fn wsb_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    wsb_clear(vm, this)?;
    let (bytes, sli_text) = {
        let data = crate::main::plugin::storage_read_vm(vm, &name)
            .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
        let sli_name = format!("{}.sli", name);
        let sli = crate::main::plugin::storage_read_text_vm(vm, &sli_name, "");
        (data, sli)
    };
    let ext = {
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
        match base.rfind('.') {
            Some(i) => base[i..].to_ascii_lowercase(),
            None => String::new(),
        }
    };
    // Compressed audio is decoded on a background thread: the script call
    // returns immediately (header probe only) and playback starts as soon as
    // the PCM is ready (installed by poll_audio).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((sr, ch, total)) =
        crate::media::audio::symphonia_decode::probe_compressed(&bytes, &ext)
    {
        let (labels, loop_start, loop_end) = match sli_text {
            Some(t) => parse_sli(&t),
            None => (Vec::new(), None, None),
        };
        let total_i = total as i64;
        let slot: PendingPcmSlot = Arc::new(std::sync::Mutex::new(None));
        let slot_bg = slot.clone();
        let ext_bg = ext.clone();
        let decoders = host_handle(vm)
            .map(|h| h.borrow().storage.audio_decoders().to_vec())
            .unwrap_or_default();
        let _ = std::thread::Builder::new()
            .name("krkr-audio-decode".to_string())
            .spawn(move || {
                let r = crate::media::audio::decode_builtin_audio(&bytes, &ext_bg)
                    .or_else(|| {
                        decoders
                            .iter()
                            .rev()
                            .find_map(|d| d.decode(&bytes, &ext_bg))
                    })
                    .unwrap_or_else(|| Err("unknown audio format".to_string()));
                let mut g = slot_bg.lock().unwrap_or_else(|e| e.into_inner());
                *g = Some(r);
            });
        {
            let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
            st.storage = name;
            st.pcm = None;
            st.pending_pcm = Some(slot);
            st.pending_play = false;
            st.channels = ch as i64;
            st.src_sample_rate = sr as i64;
            st.total_frames = total_i;
            st.frequency = sr as i64;
            st.bits = 16;
            st.opened = true;
            st.labels = labels;
            st.loop_start = loop_start.unwrap_or(0).clamp(0, total_i);
            st.loop_end = loop_end.unwrap_or(total_i).clamp(0, total_i);
            st.sample_position = 0;
            st.last_sample_position = 0;
            st.paused = false;
            st.fade = None;
            st.voice_id = None;
        }
        wsb_set_status(vm, this, "stop")?;
        return Ok(Value::Void);
    }
    let pcm = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let r = h.borrow().storage.decode_audio_i16(&bytes, &ext);
        match r {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                return Err(TjsThrow::error(format!(
                    "cannot decode audio '{}': {}",
                    name, e
                )))
            }
            None => {
                return Err(TjsThrow::error(format!("Unknown wave format {}", name)));
            }
        }
    };
    let channels = pcm.channels.max(1) as i64;
    let sample_rate = if pcm.sample_rate > 0 {
        pcm.sample_rate as i64
    } else {
        44100
    };
    let total_frames = pcm.frames() as i64;
    let (labels, loop_start, loop_end) = match sli_text {
        Some(t) => parse_sli(&t),
        None => (Vec::new(), None, None),
    };
    {
        let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
        st.storage = name;
        st.pcm = Some(Arc::new(pcm.samples));
        st.channels = channels;
        st.src_sample_rate = sample_rate;
        st.total_frames = total_frames;
        st.frequency = sample_rate;
        st.bits = 16;
        st.opened = true;
        st.labels = labels;
        st.loop_start = loop_start.unwrap_or(0).clamp(0, total_frames);
        st.loop_end = loop_end.unwrap_or(total_frames).clamp(0, total_frames);
        st.sample_position = 0;
        st.last_sample_position = 0;
        st.paused = false;
        st.fade = None;
        st.voice_id = None;
    }
    wsb_set_status(vm, this, "stop")?;
    Ok(Value::Void)
}

fn wsb_stop_voice(vm: &mut Vm, this: ObjId, reset_position: bool) -> Result<(), TjsThrow> {
    let vid = {
        let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
        let vid = st.voice_id.take();
        if reset_position {
            st.sample_position = 0;
            st.last_sample_position = 0;
        }
        vid
    };
    if let Some(id) = vid {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().audio.remove_voice(id);
        }
    }
    Ok(())
}

/// Reference `tTJSNI_WaveSoundBuffer::Clear`: stop playback, drop the decoded
/// PCM/loop/filter data and reset the status to unload.
fn wsb_clear(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let (vid, prev_status) = {
        let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
        (st.voice_id.take(), st.status.clone())
    };
    if let Some(id) = vid {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().audio.remove_voice(id);
        }
    }
    // Reference Clear() -> Stop() posts the stop status while the old decoder
    // is still present, then drops the decoded data and tries: unload.
    if prev_status != "unload" && prev_status != "stop" {
        wsb_set_status(vm, this, "stop")?;
    }
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.fade = None;
        st.opened = false;
        st.storage.clear();
        st.pcm = None;
        st.pending_pcm = None;
        st.pending_play = false;
        st.channels = 2;
        st.src_sample_rate = 44100;
        st.total_frames = 0;
        st.frequency = 44100;
        st.bits = 16;
        st.labels.clear();
        st.loop_start = 0;
        st.loop_end = 0;
        st.sample_position = 0;
        st.last_sample_position = 0;
        st.paused = false;
        st.flags = [0; WAVE_FLAG_COUNT];
    }
    wsb_set_status(vm, this, "unload")?;
    Ok(())
}

/// Native `tTJSNI_WaveSoundBuffer::Invalidate`.
fn wave_finalize(vm: &mut Vm, this: ObjId) {
    let (vid, flags_obj) = match vm.native_state_mut::<WaveSoundBufferState>(this) {
        Ok(st) => {
            let vid = st.voice_id.take();
            let flags_obj = st.flags_obj.take();
            st.fade = None;
            st.opened = false;
            st.storage.clear();
            st.pcm = None;
            st.labels.clear();
            st.loop_start = 0;
            st.loop_end = 0;
            st.sample_position = 0;
            st.last_sample_position = 0;
            st.total_frames = 0;
            st.paused = false;
            st.status = "unload".to_string();
            st.action_owner = Value::Void;
            st.flags = [0; WAVE_FLAG_COUNT];
            st.filters = None;
            (vid, flags_obj)
        }
        Err(_) => return,
    };
    if let Some(id) = vid {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().audio.remove_voice(id);
        }
    }
    if let Some(fid) = flags_obj {
        if let Ok(fs) = vm.native_state_mut::<WaveFlagsState>(fid) {
            fs.buffer = None;
        }
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().sound_buffers.retain(|id| *id != this);
    }
}

fn wsb_start_voice(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let voice = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        let Some(pcm) = st.pcm.clone() else {
            return Ok(());
        };
        let total = st.total_frames.max(0);
        let start = if st.sample_position < 0 || st.sample_position >= total {
            0
        } else {
            st.sample_position
        };
        let rate = if st.src_sample_rate > 0 {
            st.frequency as f32 / st.src_sample_rate as f32
        } else {
            1.0
        };
        Voice {
            pcm: crate::media::audio_engine::PcmData::I16(pcm),
            channels: st.channels.max(1) as usize,
            sample_rate: st.src_sample_rate.max(1) as u32,
            pos: start as f64,
            playing: true,
            paused: st.paused,
            looping: st.looping,
            loop_start: st.loop_start as f64,
            loop_end: st.loop_end as f64,
            volume: effective_volume(st),
            pan: st.pan as f32 / 100000.0,
            rate,
            finished: false,
        }
    };
    let start_pos = voice.pos as i64;
    let vid = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let mut hb = h.borrow_mut();
        hb.audio.add_voice(voice)
    };
    {
        let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
        st.voice_id = Some(vid);
        st.sample_position = start_pos;
        st.last_sample_position = start_pos;
    }
    Ok(())
}

fn wsb_play(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (opened, waiting_decode) = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        (st.opened, st.pcm.is_none() && st.pending_pcm.is_some())
    };
    if !opened {
        return Ok(Value::Void);
    }
    wsb_stop_voice(vm, this, false)?;
    if waiting_decode {
        vm.native_state_mut::<WaveSoundBufferState>(this)?
            .pending_play = true;
        wsb_set_status(vm, this, "play")?;
        return Ok(Value::Void);
    }
    wsb_start_voice(vm, this)?;
    wsb_set_status(vm, this, "play")?;
    Ok(Value::Void)
}

fn wsb_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    wsb_stop_voice(vm, this, true)?;
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.pending_play = false;
    }
    let cur = vm.native_state::<WaveSoundBufferState>(this)?.status.clone();
    if cur == "play" {
        wsb_set_status(vm, this, "stop")?;
    }
    Ok(Value::Void)
}

fn wsb_fade(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let mut to = arg_i64(args, 0).clamp(0, 100000);
    let time = arg_i64(args, 1);
    let delay = if args.len() >= 3 && !args[2].is_void() {
        arg_i64(args, 2)
    } else {
        0
    };
    if time <= 0 || delay < 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    if to < 0 {
        to = 0;
    }
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let cur_vol = vm.native_state::<WaveSoundBufferState>(this)?.volume;
    // stop current fade without event if already fading
    let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
    let delta = (to - cur_vol) * BEAT_MS / time.max(1);
    let count = time / BEAT_MS;
    let mut blank_left = delay;
    if count == 0 && blank_left == 0 {
        st.volume = to;
        st.fade = None;
        push_voice_params(vm, this)?;
        wsb_fire_fade_completed(vm, this)?;
        return Ok(Value::Void);
    }
    let _ = &mut blank_left;
    st.fade = Some(FadeState {
        target: to,
        delta,
        count,
        blank_left: delay,
        next_beat: now + BEAT_MS,
    });
    Ok(Value::Void)
}

fn wsb_stop_fade(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let target = {
        let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
        if let Some(f) = st.fade.take() {
            st.volume = f.target;
            Some(())
        } else {
            None
        }
    };
    if target.is_some() {
        push_voice_params(vm, this)?;
        wsb_fire_fade_completed(vm, this)?;
    }
    Ok(Value::Void)
}

fn wsb_reset(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(this) {
        st.fade = None;
    }
    Ok(Value::Void)
}

fn wsb_free_direct_sound(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn wsb_set_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
    st.pos_x = arg_real(args, 0, 0.0);
    st.pos_y = arg_real(args, 1, 0.0);
    st.pos_z = arg_real(args, 2, 0.0);
    Ok(Value::Void)
}

fn wsb_get_vis_buffer(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let dest_ptr = tjs2::ops::to_integer(&args[0]);
    let numsamples = tjs2::ops::to_integer(&args[1]);
    let channels = tjs2::ops::to_integer(&args[2]);
    let aheadsamples = if args.len() >= 4 {
        tjs2::ops::to_integer(&args[3])
    } else {
        0
    };
    if dest_ptr == 0 || numsamples <= 0 {
        return Ok(Value::Integer(0));
    }
    let (pcm, in_ch, total_frames, use_vis, playing, cur_pos) = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        let pcm = match st.pcm.clone() {
            Some(p) => p,
            None => return Ok(Value::Integer(0)),
        };
        let in_ch = st.channels.max(1) as usize;
        let total = st.total_frames.max(0);
        let playing = st.status == "play" && st.voice_id.is_some() && !st.paused;
        let cur = st
            .voice_id
            .and_then(|vid| {
                host_handle(vm).and_then(|h| h.borrow().audio.voice_status(vid))
            })
            .map(|(pos, _)| pos)
            .unwrap_or(st.sample_position as f64);
        (
            pcm,
            in_ch,
            total,
            st.use_vis_buffer,
            playing,
            cur,
        )
    };
    if !use_vis || !playing || total_frames <= 0 {
        return Ok(Value::Integer(0));
    }
    if channels != in_ch as i64 && channels != 1 {
        return Ok(Value::Integer(0));
    }
    let out_ch = channels as usize;
    let total_frames_usize = total_frames as usize;
    let dest = dest_ptr as usize as *mut i16;
    let mut written = 0i64;
    let mut remaining = numsamples;
    let mut off = (cur_pos.round() as i64 + aheadsamples).rem_euclid(total_frames);
    let mut dst_idx = 0usize;
    unsafe {
        while remaining > 0 {
            let avail = (total_frames - off).min(remaining);
            for i in 0..avail {
                let frame = (off + i) as usize;
                if out_ch == 1 {
                    let mut sum = 0i64;
                    for c in 0..in_ch {
                        let idx = frame * in_ch + c;
                        sum += pcm.get(idx).copied().unwrap_or(0) as i64;
                    }
                    *dest.add(dst_idx) = (sum / in_ch as i64) as i16;
                    dst_idx += 1;
                } else {
                    for c in 0..in_ch {
                        let idx = frame * in_ch + c;
                        *dest.add(dst_idx) = pcm.get(idx).copied().unwrap_or(0);
                        dst_idx += 1;
                    }
                }
            }
            written += avail;
            remaining -= avail;
            off = (off + avail) % total_frames;
            if avail == 0 {
                break;
            }
        }
    }
    let _ = total_frames_usize;
    Ok(Value::Integer(written))
}

fn wsb_on_status_changed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let status = arg_str(args, 0);
    let owner = vm.native_state::<WaveSoundBufferState>(this)?.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onStatusChanged", &[("status", Value::string(status))])?;
    Ok(Value::Void)
}

fn wsb_on_fade_completed(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let owner = vm.native_state::<WaveSoundBufferState>(this)?.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onFadeCompleted", &[])?;
    Ok(Value::Void)
}

fn wsb_on_label(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let name = arg_str(args, 0);
    let owner = vm.native_state::<WaveSoundBufferState>(this)?.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onLabel", &[("name", Value::string(name))])?;
    Ok(Value::Void)
}

// properties

macro_rules! wsb_rw_prop {
    ($g:ident, $s:ident, $f:ident, $after:expr) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer(vm.native_state::<WaveSoundBufferState>(this)?.$f))
        }
        fn $s(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let v = tjs2::ops::to_integer(&val);
            let v = $after(v);
            vm.native_state_mut::<WaveSoundBufferState>(this)?.$f = v;
            push_voice_params(vm, this)?;
            Ok(())
        }
    };
}

wsb_rw_prop!(wsb_get_volume, wsb_set_volume, volume, |v: i64| v.clamp(0, 100000));
wsb_rw_prop!(wsb_get_volume2, wsb_set_volume2, volume2, |v: i64| v.clamp(0, 100000));
wsb_rw_prop!(wsb_get_pan, wsb_set_pan, pan, |v: i64| v.clamp(-100000, 100000));
wsb_rw_prop!(wsb_get_frequency, wsb_set_frequency, frequency, |v: i64| v.max(1));

fn wsb_get_looping(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WaveSoundBufferState>(this)?.looping))
}
fn wsb_set_looping(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    vm.native_state_mut::<WaveSoundBufferState>(this)?.looping = b;
    push_voice_params(vm, this)?;
    Ok(())
}
fn wsb_get_paused(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WaveSoundBufferState>(this)?.paused))
}
fn wsb_set_paused(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    vm.native_state_mut::<WaveSoundBufferState>(this)?.paused = b;
    push_voice_params(vm, this)?;
    Ok(())
}
fn wsb_get_status(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let s = vm.native_state::<WaveSoundBufferState>(this)?.status.clone();
    Ok(Value::string(s))
}
fn wsb_get_playing(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let s = vm.native_state::<WaveSoundBufferState>(this)?.status.clone();
    Ok(Value::bool(s == "play"))
}
fn wsb_get_total_time(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<WaveSoundBufferState>(this)?;
    let ms = if st.src_sample_rate > 0 {
        st.total_frames * 1000 / st.src_sample_rate
    } else {
        0
    };
    Ok(Value::Integer(ms))
}
fn wsb_get_position(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<WaveSoundBufferState>(this)?;
    let ms = if st.src_sample_rate > 0 {
        st.sample_position * 1000 / st.src_sample_rate
    } else {
        0
    };
    Ok(Value::Integer(ms))
}
fn wsb_set_position(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let ms = tjs2::ops::to_integer(&val).max(0);
    let sr = vm.native_state::<WaveSoundBufferState>(this)?.src_sample_rate.max(1);
    wsb_set_sample_position_impl(vm, this, ms * sr / 1000)
}
fn wsb_get_sample_position(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WaveSoundBufferState>(this)?.sample_position))
}
fn wsb_set_sample_position(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let pos = tjs2::ops::to_integer(&val).max(0);
    wsb_set_sample_position_impl(vm, this, pos)
}
fn wsb_set_sample_position_impl(vm: &mut Vm, this: ObjId, pos: i64) -> Result<(), TjsThrow> {
    let (playing, vid) = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        (st.status == "play", st.voice_id)
    };
    if let Some(id) = vid {
        if playing {
            if let Some(h) = host_handle(vm) {
                h.borrow().audio.with_voice(id, |v| {
                    v.pos = pos as f64;
                });
            }
        }
    }
    let st = vm.native_state_mut::<WaveSoundBufferState>(this)?;
    st.sample_position = pos;
    st.last_sample_position = pos;
    Ok(())
}
fn wsb_get_pos_x(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<WaveSoundBufferState>(this)?.pos_x))
}
fn wsb_set_pos_x(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WaveSoundBufferState>(this)?.pos_x = tjs2::ops::to_real(&val);
    Ok(())
}
fn wsb_get_pos_y(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<WaveSoundBufferState>(this)?.pos_y))
}
fn wsb_set_pos_y(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WaveSoundBufferState>(this)?.pos_y = tjs2::ops::to_real(&val);
    Ok(())
}
fn wsb_get_pos_z(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<WaveSoundBufferState>(this)?.pos_z))
}
fn wsb_set_pos_z(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WaveSoundBufferState>(this)?.pos_z = tjs2::ops::to_real(&val);
    Ok(())
}
fn wsb_get_bits(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WaveSoundBufferState>(this)?.bits))
}
fn wsb_get_channels(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<WaveSoundBufferState>(this)?.channels))
}
fn wsb_get_flags(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Some(obj) = vm.native_state::<WaveSoundBufferState>(this)?.flags_obj {
        if vm.arena.get(obj).map(|o| !o.invalidated).unwrap_or(false) {
            return Ok(Value::Object(obj));
        }
    }
    let state = WaveFlagsState { buffer: Some(this) };
    let obj = vm.new_native_instance(&WAVE_FLAGS_CLASS, Box::new(state))?;
    vm.native_state_mut::<WaveSoundBufferState>(this)?.flags_obj = Some(obj);
    Ok(Value::Object(obj))
}
fn wsb_get_labels(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (labels, sr) = {
        let st = vm.native_state::<WaveSoundBufferState>(this)?;
        (st.labels.clone(), st.src_sample_rate.max(1))
    };
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(did) = dict {
        for (name, pos) in labels {
            let item = tjs2::new_dictionary(vm);
            if let Value::Object(iid) = item {
                vm.put_prop(iid, "name", Value::string(name.clone()));
                vm.put_prop(iid, "samplePosition", Value::Integer(pos));
                vm.put_prop(iid, "position", Value::Integer(pos * 1000 / sr));
            }
            vm.put_prop(did, &name, item);
        }
    }
    Ok(dict)
}
fn wsb_get_filters(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    if let Some(obj) = vm.native_state::<WaveSoundBufferState>(this)?.filters {
        if vm.arena.get(obj).map(|o| !o.invalidated).unwrap_or(false) {
            return Ok(Value::Object(obj));
        }
    }
    let arr = tjs2::new_array(vm, Vec::new());
    if let Value::Object(id) = arr {
        vm.native_state_mut::<WaveSoundBufferState>(this)?.filters = Some(id);
    }
    Ok(arr)
}
fn wsb_get_use_vis_buffer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<WaveSoundBufferState>(this)?.use_vis_buffer))
}
fn wsb_set_use_vis_buffer(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<WaveSoundBufferState>(this)?.use_vis_buffer = tjs2::ops::truthy(&val);
    Ok(())
}
fn wsb_get_global_volume(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().audio_global_volume;
    Ok(Value::Integer(v))
}
fn wsb_set_global_volume(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val).clamp(0, 100000);
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let mut hb = h.borrow_mut();
    hb.audio_global_volume = v;
    hb.audio.set_global_volume((v as f32 / 100000.0) * if hb.audio_focus_muted { hb.audio_mute_volume as f32 / 100000.0 } else { 1.0 });
    Ok(())
}
fn wsb_get_global_focus_mode(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let v = h.borrow().audio_global_focus_mode;
    Ok(Value::Integer(v))
}
fn wsb_set_global_focus_mode(vm: &mut Vm, _this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    h.borrow_mut().audio_global_focus_mode = tjs2::ops::to_integer(&val);
    Ok(())
}

native_class! {
    class WaveSoundBufferImpl: WAVE_SOUND_BUFFER_CLASS {
        name: "WaveSoundBuffer";
        state: WaveSoundBufferState;
        construct: wsb_construct;
        finalize: wave_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "reset" => wsb_reset),
            (method "open" => wsb_open),
            (method "play" => wsb_play),
            (method "stop" => wsb_stop),
            (method "fade" => wsb_fade),
            (method "stopFade" => wsb_stop_fade),
            (method "setPos" => wsb_set_pos),
            (method "onStatusChanged" => wsb_on_status_changed),
            (method "onFadeCompleted" => wsb_on_fade_completed),
            (method "onLabel" => wsb_on_label),
            (method "getVisBuffer" => wsb_get_vis_buffer),
            (static method "freeDirectSound" => wsb_free_direct_sound),
            (getter "position" => wsb_get_position),
            (setter "position" => wsb_set_position),
            (getter "samplePosition" => wsb_get_sample_position),
            (setter "samplePosition" => wsb_set_sample_position),
            (getter "paused" => wsb_get_paused),
            (setter "paused" => wsb_set_paused),
            (getter "totalTime" => wsb_get_total_time),
            (getter "looping" => wsb_get_looping),
            (setter "looping" => wsb_set_looping),
            (getter "volume" => wsb_get_volume),
            (setter "volume" => wsb_set_volume),
            (getter "volume2" => wsb_get_volume2),
            (setter "volume2" => wsb_set_volume2),
            (getter "pan" => wsb_get_pan),
            (setter "pan" => wsb_set_pan),
            (getter "posX" => wsb_get_pos_x),
            (setter "posX" => wsb_set_pos_x),
            (getter "posY" => wsb_get_pos_y),
            (setter "posY" => wsb_set_pos_y),
            (getter "posZ" => wsb_get_pos_z),
            (setter "posZ" => wsb_set_pos_z),
            (getter "status" => wsb_get_status),
            (getter "playing" => wsb_get_playing),
            (getter "frequency" => wsb_get_frequency),
            (setter "frequency" => wsb_set_frequency),
            (getter "bits" => wsb_get_bits),
            (getter "channels" => wsb_get_channels),
            (getter "flags" => wsb_get_flags),
            (getter "labels" => wsb_get_labels),
            (getter "filters" => wsb_get_filters),
            (getter "useVisBuffer" => wsb_get_use_vis_buffer),
            (setter "useVisBuffer" => wsb_set_use_vis_buffer),
            (static getter "PhaseVocoder" => wsb_get_phase_vocoder_class),
            (static getter "globalVolume" => wsb_get_global_volume),
            (static setter "globalVolume" => wsb_set_global_volume),
            (static getter "globalFocusMode" => wsb_get_global_focus_mode),
            (static setter "globalFocusMode" => wsb_set_global_focus_mode),
        }
    }
}

// ---------------------------------------------------------------------------
// WaveFlags: 16 integer flags shared with a WaveSoundBuffer's loop manager
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct WaveFlagsState {
    pub buffer: Option<ObjId>,
}

fn wf_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let buf = args[0]
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a WaveSoundBuffer"))?;
    vm.native_state::<WaveSoundBufferState>(buf)
        .map_err(|_| TjsThrow::error("please specify a WaveSoundBuffer"))?;
    let st = vm.native_state_mut::<WaveFlagsState>(this)?;
    st.buffer = Some(buf);
    Ok(Value::Void)
}

fn wf_reset(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let buf = vm.native_state::<WaveFlagsState>(this)?.buffer;
    if let Some(buf) = buf {
        if let Ok(ws) = vm.native_state_mut::<WaveSoundBufferState>(buf) {
            ws.flags = [0; WAVE_FLAG_COUNT];
        }
    }
    Ok(Value::Void)
}

fn wave_flags_finalize(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state_mut::<WaveFlagsState>(this) {
        st.buffer = None;
    }
}

fn wf_get_count(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(WAVE_FLAG_COUNT as i64))
}

macro_rules! wave_flag_pair {
    ($n:literal, $g:ident, $s:ident) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            let buf = vm.native_state::<WaveFlagsState>(this)?.buffer;
            if let Some(buf) = buf {
                if let Ok(ws) = vm.native_state::<WaveSoundBufferState>(buf) {
                    return Ok(Value::Integer(ws.flags[$n]));
                }
            }
            Ok(Value::Integer(0))
        }
        fn $s(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let v = tjs2::ops::to_integer(&val).clamp(0, WAVE_FLAG_MAX);
            let buf = vm.native_state::<WaveFlagsState>(this)?.buffer;
            if let Some(buf) = buf {
                if let Ok(ws) = vm.native_state_mut::<WaveSoundBufferState>(buf) {
                    ws.flags[$n] = v;
                }
            }
            Ok(())
        }
    };
}

wave_flag_pair!(0, wf_get_0, wf_set_0);
wave_flag_pair!(1, wf_get_1, wf_set_1);
wave_flag_pair!(2, wf_get_2, wf_set_2);
wave_flag_pair!(3, wf_get_3, wf_set_3);
wave_flag_pair!(4, wf_get_4, wf_set_4);
wave_flag_pair!(5, wf_get_5, wf_set_5);
wave_flag_pair!(6, wf_get_6, wf_set_6);
wave_flag_pair!(7, wf_get_7, wf_set_7);
wave_flag_pair!(8, wf_get_8, wf_set_8);
wave_flag_pair!(9, wf_get_9, wf_set_9);
wave_flag_pair!(10, wf_get_10, wf_set_10);
wave_flag_pair!(11, wf_get_11, wf_set_11);
wave_flag_pair!(12, wf_get_12, wf_set_12);
wave_flag_pair!(13, wf_get_13, wf_set_13);
wave_flag_pair!(14, wf_get_14, wf_set_14);
wave_flag_pair!(15, wf_get_15, wf_set_15);

native_class! {
    class WaveFlagsImpl: WAVE_FLAGS_CLASS {
        name: "WaveFlags";
        state: WaveFlagsState;
        construct: wf_construct;
        finalize: wave_flags_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "reset" => wf_reset),
            (getter "count" => wf_get_count),
            (getter "0" => wf_get_0), (setter "0" => wf_set_0),
            (getter "1" => wf_get_1), (setter "1" => wf_set_1),
            (getter "2" => wf_get_2), (setter "2" => wf_set_2),
            (getter "3" => wf_get_3), (setter "3" => wf_set_3),
            (getter "4" => wf_get_4), (setter "4" => wf_set_4),
            (getter "5" => wf_get_5), (setter "5" => wf_set_5),
            (getter "6" => wf_get_6), (setter "6" => wf_set_6),
            (getter "7" => wf_get_7), (setter "7" => wf_set_7),
            (getter "8" => wf_get_8), (setter "8" => wf_set_8),
            (getter "9" => wf_get_9), (setter "9" => wf_set_9),
            (getter "10" => wf_get_10), (setter "10" => wf_set_10),
            (getter "11" => wf_get_11), (setter "11" => wf_set_11),
            (getter "12" => wf_get_12), (setter "12" => wf_set_12),
            (getter "13" => wf_get_13), (setter "13" => wf_set_13),
            (getter "14" => wf_get_14), (setter "14" => wf_set_14),
            (getter "15" => wf_get_15), (setter "15" => wf_set_15),
        }
    }
}

// ---------------------------------------------------------------------------
// PhaseVocoder
// ---------------------------------------------------------------------------

pub struct PhaseVocoderState {
    pub window: i64,
    pub overlap: i64,
    pub pitch: f64,
    pub time: f64,
    pub handle: i64,
}

impl Default for PhaseVocoderState {
    fn default() -> Self {
        PhaseVocoderState {
            window: 4096,
            overlap: 0,
            pitch: 1.0,
            time: 1.0,
            handle: 0,
        }
    }
}

impl PhaseVocoderState {
    fn params(&self) -> crate::media::phase_vocoder::PhaseVocoderParams {
        crate::media::phase_vocoder::PhaseVocoderParams {
            window: self.window.max(64) as u32,
            overlap: self.overlap.max(0) as u32,
            pitch: self.pitch as f32,
            time: self.time as f32,
        }
    }
}

fn pv_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn pv_get_interface(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let (handle, params) = {
        let st = vm.native_state::<PhaseVocoderState>(this)?;
        (st.handle, st.params())
    };
    if handle != 0 {
        return Ok(Value::Integer(handle));
    }
    let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
    let handle = {
        let mut hb = h.borrow_mut();
        let handle = hb.next_phase_vocoder_handle;
        hb.next_phase_vocoder_handle += 8;
        let shared = std::sync::Arc::new(std::sync::Mutex::new(params));
        hb.phase_vocoders.insert(handle, shared);
        handle
    };
    vm.native_state_mut::<PhaseVocoderState>(this)?.handle = handle;
    Ok(Value::Integer(handle))
}

fn pv_sync_params(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    let (handle, params) = {
        let st = vm.native_state::<PhaseVocoderState>(this)?;
        (st.handle, st.params())
    };
    if handle == 0 {
        return Ok(());
    }
    if let Some(h) = host_handle(vm) {
        let hb = h.borrow();
        if let Some(shared) = hb.phase_vocoders.get(&handle) {
            if let Ok(mut p) = shared.lock() {
                *p = params;
            }
        }
    }
    Ok(())
}
fn pv_get_window(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<PhaseVocoderState>(this)?.window))
}
fn pv_finalize(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let handle = match vm.native_state_mut::<PhaseVocoderState>(this) {
        Ok(st) => {
            let h = st.handle;
            st.handle = 0;
            h
        }
        Err(_) => return Ok(Value::Void),
    };
    if handle != 0 {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().phase_vocoders.remove(&handle);
        }
    }
    Ok(Value::Void)
}

fn pv_native_finalize(vm: &mut Vm, this: ObjId) {
    let _ = pv_finalize(vm, this, &[]);
}
fn pv_set_window(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    match v {
        64 | 128 | 256 | 512 | 1024 | 2048 | 4096 | 8192 | 16384 | 32768 => {}
        _ => {
            return Err(TjsThrow::error(
                "Invalid window size must be in 64 to 32768",
            ))
        }
    }
    vm.native_state_mut::<PhaseVocoderState>(this)?.window = v;
    pv_sync_params(vm, this)
}
fn pv_get_overlap(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<PhaseVocoderState>(this)?.overlap))
}
fn pv_set_overlap(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    match v {
        0 | 2 | 4 | 8 | 16 | 32 => {}
        _ => {
            return Err(TjsThrow::error(
                "Invalid overlap count must be in 2 to 32",
            ))
        }
    }
    vm.native_state_mut::<PhaseVocoderState>(this)?.overlap = v;
    pv_sync_params(vm, this)
}
fn pv_get_pitch(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PhaseVocoderState>(this)?.pitch))
}
fn pv_set_pitch(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_real(&val) as f32 as f64;
    vm.native_state_mut::<PhaseVocoderState>(this)?.pitch = v;
    pv_sync_params(vm, this)
}
fn pv_get_time(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<PhaseVocoderState>(this)?.time))
}
fn pv_set_time(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_real(&val) as f32 as f64;
    vm.native_state_mut::<PhaseVocoderState>(this)?.time = v;
    pv_sync_params(vm, this)
}

fn wsb_get_phase_vocoder_class(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let id = vm.create_native_class_object(&PHASE_VOCODER_CLASS)?;
    Ok(Value::Object(id))
}

native_class! {
    class PhaseVocoderImpl: PHASE_VOCODER_CLASS {
        name: "PhaseVocoder";
        state: PhaseVocoderState;
        construct: pv_noop;
        finalize: pv_native_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "interface" => pv_get_interface),
            (getter "window" => pv_get_window),
            (setter "window" => pv_set_window),
            (getter "overlap" => pv_get_overlap),
            (setter "overlap" => pv_set_overlap),
            (getter "pitch" => pv_get_pitch),
            (setter "pitch" => pv_set_pitch),
            (getter "time" => pv_get_time),
            (setter "time" => pv_set_time),
        }
    }
}

// ---------------------------------------------------------------------------
// CDDASoundBuffer
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct CddaState {
    pub action_owner: Value,
    pub status: String,
    pub track: i64,
    pub paused: bool,
    pub looping: bool,
    pub volume: i64,
    pub volume2: i64,
    pub total_time: i64,
    pub base_pos: i64,
    pub start_ms: i64,
    pub playing: bool,
    pub fade: Option<FadeState>,
}

fn cdda_status_str(s: &str) -> String {
    s.to_string()
}

impl Default for CddaState {
    fn default() -> Self {
        cdda_default()
    }
}

fn cdda_default() -> CddaState {
    CddaState {
        action_owner: Value::Void,
        status: "unload".to_string(),
        track: 0,
        paused: false,
        looping: false,
        volume: 100000,
        volume2: 100000,
        total_time: 0,
        base_pos: 0,
        start_ms: 0,
        playing: false,
        fade: None,
    }
}

fn cdda_set_status(vm: &mut Vm, this: ObjId, s: &str) -> Result<(), TjsThrow> {
    let cur = vm.native_state::<CddaState>(this)?.status.clone();
    if cur == s {
        return Ok(());
    }
    vm.native_state_mut::<CddaState>(this)?.status = cdda_status_str(s);
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(
            Value::Object(this),
            "onStatusChanged",
            vec![Value::string(s)],
        )?;
    }
    Ok(())
}

fn cdda_fire_fade(vm: &mut Vm, this: ObjId) -> Result<(), TjsThrow> {
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(Value::Object(this), "onFadeCompleted", Vec::new())?;
    }
    Ok(())
}

fn cdda_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let owner = arg(args, 0);
    if let Ok(st) = vm.native_state_mut::<CddaState>(this) {
        *st = cdda_default();
        st.action_owner = owner;
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        if !hb.sound_buffers.contains(&this) {
            hb.sound_buffers.push(this);
        }
    }
    Ok(Value::Void)
}

fn cdda_finalize(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state_mut::<CddaState>(this) {
        st.playing = false;
        st.status = "unload".to_string();
        st.base_pos = 0;
        st.start_ms = 0;
        st.fade = None;
        st.action_owner = Value::Void;
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().sound_buffers.retain(|id| *id != this);
    }
}

fn cdda_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let storage = arg_str(args, 0);
    // parse drive/track: "d:\\track02.cda" or track number
    let mut track = 0i64;
    if let Some(p) = storage.rfind("track") {
        let digits: String = storage[p + 5..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<i64>() {
            track = n;
        }
    }
    {
        let st = vm.native_state_mut::<CddaState>(this)?;
        st.track = track;
        st.playing = false;
        st.base_pos = 0;
        st.total_time = 0;
        st.fade = None;
    }
    cdda_set_status(vm, this, "stop")?;
    Ok(Value::Void)
}

fn cdda_play(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    {
        let st = vm.native_state_mut::<CddaState>(this)?;
        st.playing = true;
        st.start_ms = now - st.base_pos;
        st.base_pos = 0;
    }
    cdda_set_status(vm, this, "play")?;
    Ok(Value::Void)
}

fn cdda_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    {
        let st = vm.native_state_mut::<CddaState>(this)?;
        st.playing = false;
        st.base_pos = 0;
        st.start_ms = 0;
    }
    let cur = vm.native_state::<CddaState>(this)?.status.clone();
    if cur == "play" {
        cdda_set_status(vm, this, "stop")?;
    }
    Ok(Value::Void)
}

fn cdda_fade(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let to = arg_i64(args, 0).clamp(0, 100000);
    let time = arg_i64(args, 1);
    let delay = if args.len() >= 3 && !args[2].is_void() { arg_i64(args, 2) } else { 0 };
    if time <= 0 || delay < 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let cur = vm.native_state::<CddaState>(this)?.volume;
    let st = vm.native_state_mut::<CddaState>(this)?;
    let delta = (to - cur) * BEAT_MS / time.max(1);
    let count = time / BEAT_MS;
    if count == 0 && delay == 0 {
        st.volume = to;
        st.fade = None;
        cdda_fire_fade(vm, this)?;
        return Ok(Value::Void);
    }
    st.fade = Some(FadeState { target: to, delta, count, blank_left: delay, next_beat: now + BEAT_MS });
    Ok(Value::Void)
}

fn cdda_stop_fade(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let had = {
        let st = vm.native_state_mut::<CddaState>(this)?;
        if let Some(f) = st.fade.take() {
            st.volume = f.target;
            true
        } else {
            false
        }
    };
    if had {
        cdda_fire_fade(vm, this)?;
    }
    Ok(Value::Void)
}

fn cdda_on_status_changed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let status = arg_str(args, 0);
    let owner = vm.native_state::<CddaState>(this)?.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onStatusChanged", &[("status", Value::string(status))])?;
    Ok(Value::Void)
}
fn cdda_on_fade_completed(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let owner = vm.native_state::<CddaState>(this)?.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onFadeCompleted", &[])?;
    Ok(Value::Void)
}

fn cdda_get_position(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state::<CddaState>(this)?;
    let pos = if st.playing && !st.paused {
        st.base_pos + (now - st.start_ms).max(0)
    } else {
        st.base_pos
    };
    Ok(Value::Integer(pos.max(0)))
}
fn cdda_set_position(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let pos = tjs2::ops::to_integer(&val).max(0);
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state_mut::<CddaState>(this)?;
    st.base_pos = pos;
    st.start_ms = now;
    Ok(())
}
fn cdda_get_paused(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<CddaState>(this)?.paused))
}
fn cdda_set_paused(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state_mut::<CddaState>(this)?;
    if st.paused != b {
        if b {
            if st.playing {
                st.base_pos += (now - st.start_ms).max(0);
            }
        } else {
            st.start_ms = now;
        }
        st.paused = b;
    }
    Ok(())
}
fn cdda_get_total_time(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<CddaState>(this)?.total_time))
}
fn cdda_get_looping(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<CddaState>(this)?.looping))
}
fn cdda_set_looping(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<CddaState>(this)?.looping = tjs2::ops::truthy(&val);
    Ok(())
}
fn cdda_get_volume(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<CddaState>(this)?.volume))
}
fn cdda_set_volume(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<CddaState>(this)?.volume = tjs2::ops::to_integer(&val).clamp(0, 100000);
    Ok(())
}
fn cdda_get_volume2(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<CddaState>(this)?.volume2))
}
fn cdda_set_volume2(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<CddaState>(this)?.volume2 = tjs2::ops::to_integer(&val).clamp(0, 100000);
    Ok(())
}
fn cdda_get_status(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let s = vm.native_state::<CddaState>(this)?.status.clone();
    Ok(Value::string(s))
}

native_class! {
    class CddasoundBufferImpl: CDDA_SOUND_BUFFER_CLASS {
        name: "CDDASoundBuffer";
        state: CddaState;
        construct: cdda_construct;
        finalize: cdda_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "open" => cdda_open),
            (method "play" => cdda_play),
            (method "stop" => cdda_stop),
            (method "fade" => cdda_fade),
            (method "stopFade" => cdda_stop_fade),
            (method "onStatusChanged" => cdda_on_status_changed),
            (method "onFadeCompleted" => cdda_on_fade_completed),
            (getter "position" => cdda_get_position),
            (setter "position" => cdda_set_position),
            (getter "paused" => cdda_get_paused),
            (setter "paused" => cdda_set_paused),
            (getter "totalTime" => cdda_get_total_time),
            (getter "looping" => cdda_get_looping),
            (setter "looping" => cdda_set_looping),
            (getter "volume" => cdda_get_volume),
            (setter "volume" => cdda_set_volume),
            (getter "volume2" => cdda_get_volume2),
            (setter "volume2" => cdda_set_volume2),
            (getter "status" => cdda_get_status),
        }
    }
}

// ---------------------------------------------------------------------------
// MIDISoundBuffer
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct MidiState {
    pub cdda: CddaState,
    pub opened: bool,
}

impl Default for MidiState {
    fn default() -> Self {
        MidiState { cdda: cdda_default(), opened: false }
    }
}

fn midi_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let owner = arg(args, 0);
    if let Ok(st) = vm.native_state_mut::<MidiState>(this) {
        st.cdda = cdda_default();
        st.cdda.action_owner = owner;
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        if !hb.sound_buffers.contains(&this) {
            hb.sound_buffers.push(this);
        }
    }
    Ok(Value::Void)
}

fn midi_finalize(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state_mut::<MidiState>(this) {
        st.opened = false;
        st.cdda.playing = false;
        st.cdda.status = "unload".to_string();
        st.cdda.base_pos = 0;
        st.cdda.start_ms = 0;
        st.cdda.fade = None;
        st.cdda.action_owner = Value::Void;
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().sound_buffers.retain(|id| *id != this);
    }
}

fn parse_smf_duration_ms(bytes: &[u8]) -> i64 {
    // Minimal standard MIDI file parser for total duration.
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        return 0;
    }
    let division = u16::from_be_bytes([bytes[12], bytes[13]]) as i64;
    if division & 0x8000 != 0 {
        return 0;
    }
    let ppq = division.max(1);
    let mut pos = 14usize;
    let mut tempo: i64 = 500000; // us per quarter
    let mut max_ticks: i64 = 0;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos += 8;
        if pos + len > bytes.len() {
            break;
        }
        if id == b"MTrk" {
            let track = &bytes[pos..pos + len];
            let mut i = 0usize;
            let mut ticks: i64 = 0;
            let mut running: u8 = 0;
            while i < track.len() {
                // delta time
                let mut delta: i64 = 0;
                loop {
                    if i >= track.len() {
                        break;
                    }
                    let b = track[i];
                    i += 1;
                    delta = (delta << 7) | (b & 0x7f) as i64;
                    if b & 0x80 == 0 {
                        break;
                    }
                }
                ticks += delta;
                if i >= track.len() {
                    break;
                }
                let mut status = track[i];
                if status & 0x80 != 0 {
                    i += 1;
                    if status < 0xf0 {
                        running = status;
                    }
                } else {
                    status = running;
                    if status == 0 {
                        break;
                    }
                }
                match status & 0xf0 {
                    0x80 | 0x90 | 0xa0 | 0xb0 | 0xe0 => {
                        i += 2;
                    }
                    0xc0 | 0xd0 => {
                        i += 1;
                    }
                    0xf0 => {
                        if status == 0xff {
                            if i >= track.len() {
                                break;
                            }
                            let meta = track[i];
                            i += 1;
                            let mut l: usize = 0;
                            loop {
                                if i >= track.len() {
                                    break;
                                }
                                let b = track[i];
                                i += 1;
                                l = (l << 7) | (b & 0x7f) as usize;
                                if b & 0x80 == 0 {
                                    break;
                                }
                            }
                            if meta == 0x51 && l >= 3 && i + 3 <= track.len() {
                                tempo = ((track[i] as i64) << 16)
                                    | ((track[i + 1] as i64) << 8)
                                    | track[i + 2] as i64;
                            }
                            i += l;
                        } else if status == 0xf0 || status == 0xf7 {
                            let mut l: usize = 0;
                            loop {
                                if i >= track.len() {
                                    break;
                                }
                                let b = track[i];
                                i += 1;
                                l = (l << 7) | (b & 0x7f) as usize;
                                if b & 0x80 == 0 {
                                    break;
                                }
                            }
                            i += l;
                        }
                    }
                    _ => break,
                }
            }
            if ticks > max_ticks {
                max_ticks = ticks;
            }
        }
        pos += len;
    }
    max_ticks * tempo / ppq / 1000
}

fn midi_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let bytes = crate::main::plugin::storage_read_vm(vm, &name)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    let total = parse_smf_duration_ms(&bytes);
    {
        let st = vm.native_state_mut::<MidiState>(this)?;
        st.opened = true;
        st.cdda.track = 0;
        st.cdda.total_time = total;
        st.cdda.base_pos = 0;
        st.cdda.playing = false;
        st.cdda.fade = None;
    }
    cdda_set_status_generic(vm, this, "stop")?;
    Ok(Value::Void)
}

fn cdda_set_status_generic(vm: &mut Vm, this: ObjId, s: &str) -> Result<(), TjsThrow> {
    let cur = vm
        .native_state::<MidiState>(this)
        .map(|m| m.cdda.status.clone())
        .or_else(|_| vm.native_state::<CddaState>(this).map(|c| c.status.clone()))
        .unwrap_or_default();
    if cur == s {
        return Ok(());
    }
    if let Ok(m) = vm.native_state_mut::<MidiState>(this) {
        m.cdda.status = s.to_string();
    } else if let Ok(c) = vm.native_state_mut::<CddaState>(this) {
        c.status = s.to_string();
    }
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(Value::Object(this), "onStatusChanged", vec![Value::string(s)])?;
    }
    Ok(())
}

fn midi_play(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    {
        let st = vm.native_state_mut::<MidiState>(this)?;
        st.cdda.playing = true;
        st.cdda.start_ms = now;
        st.cdda.base_pos = 0;
    }
    cdda_set_status_generic(vm, this, "play")?;
    Ok(Value::Void)
}
fn midi_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    {
        let st = vm.native_state_mut::<MidiState>(this)?;
        st.cdda.playing = false;
        st.cdda.base_pos = 0;
        st.cdda.start_ms = 0;
    }
    let cur = vm.native_state::<MidiState>(this)?.cdda.status.clone();
    if cur == "play" {
        cdda_set_status_generic(vm, this, "stop")?;
    }
    Ok(Value::Void)
}
fn midi_fade(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let to = arg_i64(args, 0).clamp(0, 100000);
    let time = arg_i64(args, 1);
    let delay = if args.len() >= 3 && !args[2].is_void() { arg_i64(args, 2) } else { 0 };
    if time <= 0 || delay < 0 {
        return Err(TjsThrow::error("invalid parameter"));
    }
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state_mut::<MidiState>(this)?;
    let delta = (to - st.cdda.volume) * BEAT_MS / time.max(1);
    let count = time / BEAT_MS;
    if count == 0 && delay == 0 {
        st.cdda.volume = to;
        st.cdda.fade = None;
        let _ = vm.call_method(Value::Object(this), "onFadeCompleted", Vec::new());
        return Ok(Value::Void);
    }
    st.cdda.fade = Some(FadeState { target: to, delta, count, blank_left: delay, next_beat: now + BEAT_MS });
    Ok(Value::Void)
}
fn midi_stop_fade(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let had = {
        let st = vm.native_state_mut::<MidiState>(this)?;
        if let Some(f) = st.cdda.fade.take() {
            st.cdda.volume = f.target;
            true
        } else {
            false
        }
    };
    if had {
        let _ = vm.call_method(Value::Object(this), "onFadeCompleted", Vec::new());
    }
    Ok(Value::Void)
}
fn midi_on_status_changed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let status = arg_str(args, 0);
    let owner = vm.native_state::<MidiState>(this)?.cdda.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onStatusChanged", &[("status", Value::string(status))])?;
    Ok(Value::Void)
}
fn midi_on_fade_completed(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let owner = vm.native_state::<MidiState>(this)?.cdda.action_owner.clone();
    dispatch_owner_event(vm, this, &owner, "onFadeCompleted", &[])?;
    Ok(Value::Void)
}
fn midi_midi_out(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn midi_get_position(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state::<MidiState>(this)?;
    let pos = if st.cdda.playing && !st.cdda.paused {
        st.cdda.base_pos + (now - st.cdda.start_ms).max(0)
    } else {
        st.cdda.base_pos
    };
    Ok(Value::Integer(pos.max(0)))
}
fn midi_set_position(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let pos = tjs2::ops::to_integer(&val).max(0);
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state_mut::<MidiState>(this)?;
    st.cdda.base_pos = pos;
    st.cdda.start_ms = now;
    Ok(())
}
fn midi_get_paused(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MidiState>(this)?.cdda.paused))
}
fn midi_set_paused(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let now = host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0);
    let st = vm.native_state_mut::<MidiState>(this)?;
    if st.cdda.paused != b {
        if b && st.cdda.playing {
            st.cdda.base_pos += (now - st.cdda.start_ms).max(0);
        } else {
            st.cdda.start_ms = now;
        }
        st.cdda.paused = b;
    }
    Ok(())
}
fn midi_get_total_time(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<MidiState>(this)?.cdda.total_time))
}
fn midi_get_looping(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MidiState>(this)?.cdda.looping))
}
fn midi_set_looping(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MidiState>(this)?.cdda.looping = tjs2::ops::truthy(&val);
    Ok(())
}
fn midi_get_volume(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<MidiState>(this)?.cdda.volume))
}
fn midi_set_volume(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MidiState>(this)?.cdda.volume = tjs2::ops::to_integer(&val).clamp(0, 100000);
    Ok(())
}
fn midi_get_volume2(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<MidiState>(this)?.cdda.volume2))
}
fn midi_set_volume2(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MidiState>(this)?.cdda.volume2 = tjs2::ops::to_integer(&val).clamp(0, 100000);
    Ok(())
}
fn midi_get_status(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let s = vm.native_state::<MidiState>(this)?.cdda.status.clone();
    Ok(Value::string(s))
}

native_class! {
    class MidiSoundBufferImpl: MIDI_SOUND_BUFFER_CLASS {
        name: "MIDISoundBuffer";
        state: MidiState;
        construct: midi_construct;
        finalize: midi_finalize;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "open" => midi_open),
            (method "play" => midi_play),
            (method "stop" => midi_stop),
            (method "fade" => midi_fade),
            (method "stopFade" => midi_stop_fade),
            (method "onStatusChanged" => midi_on_status_changed),
            (method "onFadeCompleted" => midi_on_fade_completed),
            (method "midiOut" => midi_midi_out),
            (getter "position" => midi_get_position),
            (setter "position" => midi_set_position),
            (getter "paused" => midi_get_paused),
            (setter "paused" => midi_set_paused),
            (getter "totalTime" => midi_get_total_time),
            (getter "looping" => midi_get_looping),
            (setter "looping" => midi_set_looping),
            (getter "volume" => midi_get_volume),
            (setter "volume" => midi_set_volume),
            (getter "volume2" => midi_get_volume2),
            (setter "volume2" => midi_set_volume2),
            (getter "status" => midi_get_status),
        }
    }
}

// ---------------------------------------------------------------------------
// Engine polling
// ---------------------------------------------------------------------------

fn fade_tick(
    fade: &mut Option<FadeState>,
    volume: &mut i64,
    now: i64,
) -> bool {
    let Some(f) = fade.as_mut() else { return false };
    let mut completed = false;
    while now >= f.next_beat {
        f.next_beat += BEAT_MS;
        if f.blank_left > 0 {
            f.blank_left -= BEAT_MS;
            if f.blank_left < 0 {
                f.blank_left = 0;
            }
        } else if f.count > 0 {
            if f.count == 1 {
                *volume = f.target;
                *fade = None;
                completed = true;
                break;
            } else {
                f.count -= 1;
                *volume = (*volume + f.delta).clamp(0, 100000);
            }
        } else {
            *fade = None;
            completed = true;
            break;
        }
    }
    completed
}

/// Poll all sound buffers (called by the app loop). Handles playback end,
/// labels, fades and status transitions.
pub fn poll_audio(vm: &mut Vm, now: i64) -> Result<(), TjsThrow> {
    let buffers: Vec<ObjId> = match host_handle(vm) {
        Some(h) => {
            let mut hb = h.borrow_mut();
            let dt = hb.audio_last_poll.elapsed().as_secs_f64();
            hb.audio_last_poll = crate::util::Instant::now();
            hb.audio.advance_silent(dt);
            hb.sound_buffers.clone()
        }
        None => return Ok(()),
    };
    for id in buffers {
        if vm.arena.get(id).is_none() {
            continue;
        }
        // WaveSoundBuffer
        if vm.native_state::<WaveSoundBufferState>(id).is_ok() {
            poll_wsb(vm, id, now)?;
            continue;
        }
        if vm.native_state::<CddaState>(id).is_ok() {
            poll_cdda(vm, id, now)?;
            continue;
        }
        if vm.native_state::<MidiState>(id).is_ok() {
            poll_midi(vm, id, now)?;
            continue;
        }
    }
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        hb.sound_buffers
            .retain(|id| vm.arena.get(*id).map(|o| !o.invalidated).unwrap_or(false));
    }
    Ok(())
}

fn poll_wsb(vm: &mut Vm, id: ObjId, now: i64) -> Result<(), TjsThrow> {
    // Complete a background decode if it finished: install the PCM and start
    // the voice if playback was requested while decoding.
    let ready = match vm.native_state::<WaveSoundBufferState>(id) {
        Ok(st) => st.pending_pcm.as_ref().and_then(|slot| {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take()
        }),
        Err(_) => return Ok(()),
    };
    if let Some(result) = ready {
        let want_play = {
            let st = vm.native_state_mut::<WaveSoundBufferState>(id)?;
            st.pending_pcm = None;
            let want = st.pending_play;
            st.pending_play = false;
            match result {
                Ok(pcm) => {
                    if pcm.channels > 0 {
                        st.channels = pcm.channels as i64;
                    }
                    if pcm.sample_rate > 0 {
                        st.src_sample_rate = pcm.sample_rate as i64;
                        st.frequency = pcm.sample_rate as i64;
                    }
                    let total = pcm.frames() as i64;
                    st.total_frames = total;
                    if st.loop_end <= 0 || st.loop_end > total {
                        st.loop_end = total;
                    }
                    if st.loop_start < 0 {
                        st.loop_start = 0;
                    }
                    if st.loop_start > st.loop_end {
                        st.loop_start = st.loop_end;
                    }
                    st.pcm = Some(Arc::new(pcm.samples));
                    want
                }
                Err(_) => {
                    st.opened = false;
                    want
                }
            }
        };
        if want_play {
            if vm.native_state::<WaveSoundBufferState>(id)?.opened {
                wsb_start_voice(vm, id)?;
            } else {
                wsb_set_status(vm, id, "stop")?;
            }
        }
    }
    let voice_id = match vm.native_state::<WaveSoundBufferState>(id) {
        Ok(st) => st.voice_id,
        Err(_) => return Ok(()),
    };
    let mut stopped = false;
    if let Some(vid) = voice_id {
        let status = host_handle(vm).and_then(|h| h.borrow().audio.voice_status(vid));
        match status {
            Some((pos, false)) => {
                let cur = pos.round() as i64;
                let labels: Vec<(String, i64)> = {
                    let st = vm.native_state_mut::<WaveSoundBufferState>(id)?;
                    let labels = st.labels.clone();
                    let last = st.last_sample_position;
                    st.sample_position = cur;
                    st.last_sample_position = cur;
                    labels
                        .into_iter()
                        .filter(|(_, lp)| {
                            if cur >= last {
                                *lp > last && *lp <= cur
                            } else {
                                *lp > last || (*lp >= 0 && *lp <= cur)
                            }
                        })
                        .collect()
                };
                for (name, _) in labels {
                    let _ = wsb_fire_label(vm, id, &name);
                }
            }
            _ => {
                // Finished or removed from the mixer: stop playback.
                if let Some(h) = host_handle(vm) {
                    h.borrow_mut().audio.remove_voice(vid);
                }
                if let Ok(st) = vm.native_state_mut::<WaveSoundBufferState>(id) {
                    st.voice_id = None;
                    st.sample_position = 0;
                    st.last_sample_position = 0;
                }
                stopped = true;
            }
        }
    }
    if stopped {
        let _ = wsb_set_status(vm, id, "stop");
    }
    // Fade processing is independent of playback end (reference
    // tTJSNI_BaseSoundBuffer::TimerBeatHandler runs before the stop check).
    let completed = {
        let Some(st) = vm.native_state_mut::<WaveSoundBufferState>(id).ok() else { return Ok(()) };
        let mut vol = st.volume;
        let done = fade_tick(&mut st.fade, &mut vol, now);
        let changed = vol != st.volume;
        st.volume = vol;
        if done || changed {
            let _ = push_voice_params(vm, id);
            done
        } else {
            false
        }
    };
    if completed {
        let _ = wsb_fire_fade_completed(vm, id);
    }
    Ok(())
}

fn poll_cdda(vm: &mut Vm, id: ObjId, now: i64) -> Result<(), TjsThrow> {
    let (done, changed) = {
        let Ok(st) = vm.native_state_mut::<CddaState>(id) else { return Ok(()) };
        let mut vol = st.volume;
        let done = fade_tick(&mut st.fade, &mut vol, now);
        let changed = vol != st.volume;
        st.volume = vol;
        if st.playing && !st.paused && !st.looping && st.total_time > 0 {
            let pos = st.base_pos + (now - st.start_ms).max(0);
            if pos >= st.total_time {
                st.playing = false;
                st.base_pos = 0;
                st.start_ms = 0;
                let _ = cdda_set_status(vm, id, "stop");
                // continue to fade? handled below
                return Ok(());
            }
        }
        (done, changed)
    };
    let _ = changed;
    if done {
        if vm.arena.get(id).is_some() {
            let _ = vm.call_method(Value::Object(id), "onFadeCompleted", Vec::new());
        }
    }
    Ok(())
}

fn poll_midi(vm: &mut Vm, id: ObjId, now: i64) -> Result<(), TjsThrow> {
    let done = {
        let Ok(st) = vm.native_state_mut::<MidiState>(id) else { return Ok(()) };
        let mut vol = st.cdda.volume;
        let done = fade_tick(&mut st.cdda.fade, &mut vol, now);
        st.cdda.volume = vol;
        if st.cdda.playing && !st.cdda.paused && !st.cdda.looping && st.cdda.total_time > 0 {
            let pos = st.cdda.base_pos + (now - st.cdda.start_ms).max(0);
            if pos >= st.cdda.total_time {
                st.cdda.playing = false;
                st.cdda.base_pos = 0;
                st.cdda.start_ms = 0;
                let _ = cdda_set_status_generic(vm, id, "stop");
                return Ok(());
            }
        }
        done
    };
    if done {
        if vm.arena.get(id).is_some() {
            let _ = vm.call_method(Value::Object(id), "onFadeCompleted", Vec::new());
        }
    }
    Ok(())
}

