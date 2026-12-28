//! VideoOverlay native class — movie state machine on top of the replaceable
//! movie demuxer/decoder backends in `crate::media::movie`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::media::movie::{
    self, MovieDecoder, MovieFrame, MoviePacket, MovieStream, StreamKind, VideoFrame,
};
use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::media::audio_engine::Voice;
use crate::classes::layer_core::LayerState;
use crate::classes::window::{invoke_action, WindowState};
use crate::main::host::{arg, arg_i64, arg_str, host_handle};

pub struct AudioData {
    pub sample_rate: u32,
    pub channels: usize,
    pub samples: Arc<Vec<f32>>,
}

pub struct MovieInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub total_time_ms: i64,
    pub duration_ms: i64,
    pub sample_count: usize,
}

pub struct VideoPlayer {
    pub data: Arc<Vec<u8>>,
    pub info: MovieInfo,
    pub video_stream: MovieStream,
    pub video_packets: Vec<MoviePacket>,
    pub next_packet: usize,
    pub video_decoder: Option<Box<dyn MovieDecoder>>,
    pub decoded: BTreeMap<i64, VideoFrame>,
    pub drained: bool,
    pub last_presented_pts: Option<i64>,
    pub audio: Option<AudioData>,
    pub failed: bool,
}

fn collect_audio_frames(
    decoder: &mut dyn MovieDecoder,
    samples: &mut Vec<f32>,
    rate: &mut u32,
    channels: &mut u32,
) {
    while let Some(frame) = decoder.receive() {
        if let MovieFrame::Audio(a) = frame {
            if *rate == 0 {
                *rate = a.sample_rate;
            }
            if *channels == 0 {
                *channels = a.channels;
            }
            if a.channels == *channels {
                samples.extend_from_slice(&a.samples);
            }
        }
    }
}

fn decode_audio_track(decoder: &mut dyn MovieDecoder, packets: &[MoviePacket]) -> (Vec<f32>, u32, u32) {
    let mut samples = Vec::new();
    let mut rate = 0u32;
    let mut channels = 0u32;
    for pkt in packets {
        let mut tries = 0;
        loop {
            let ok = decoder.feed(pkt).unwrap_or(true);
            collect_audio_frames(decoder, &mut samples, &mut rate, &mut channels);
            if ok || tries >= 3 {
                break;
            }
            tries += 1;
        }
    }
    decoder.drain();
    collect_audio_frames(decoder, &mut samples, &mut rate, &mut channels);
    (samples, rate, channels)
}

impl VideoPlayer {
    pub fn open(
        bytes: Vec<u8>,
        hint: &str,
        audio_decoders: &[Arc<dyn crate::media::audio::AudioDecoder>],
    ) -> Result<Self, String> {
        let data = Arc::new(bytes);
        let mut demuxer = movie::open_movie_demuxer(data.clone(), hint)
            .ok_or_else(|| "no movie demuxer recognized this file".to_string())?;
        let streams = demuxer.streams().to_vec();
        let video_stream = streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .cloned()
            .ok_or_else(|| "movie has no video stream".to_string())?;
        let audio_stream = streams.iter().find(|s| s.kind == StreamKind::Audio).cloned();

        let mut video_packets = Vec::new();
        let mut audio_packets = Vec::new();
        while let Some(pkt) = demuxer.read_packet()? {
            if pkt.stream == video_stream.id {
                video_packets.push(pkt);
            } else if let Some(a) = &audio_stream {
                if pkt.stream == a.id {
                    audio_packets.push(pkt);
                }
            }
        }
        let demuxer_duration = demuxer.duration_ms();

        let video_decoder = movie::create_movie_decoder(&video_stream).ok_or_else(|| {
            format!(
                "no video decoder available for codec '{}'",
                video_stream.codec
            )
        })?;

        let audio = if let Some(astream) = &audio_stream {
            let mut decoded = None;
            if let Some(mut adec) = movie::create_movie_decoder(astream) {
                let (samples, rate, channels) = decode_audio_track(adec.as_mut(), &audio_packets);
                if !samples.is_empty() && channels > 0 {
                    let rate = if rate > 0 {
                        rate
                    } else {
                        astream.sample_rate.max(0) as u32
                    };
                    decoded = Some(AudioData {
                        sample_rate: rate,
                        channels: channels as usize,
                        samples: Arc::new(samples),
                    });
                }
            }
            decoded
        } else {
            None
        };
        let audio = audio.or_else(|| {
            let ext = {
                let base = hint.rsplit(['/', '\\']).next().unwrap_or(hint);
                match base.rfind('.') {
                    Some(i) => base[i..].to_ascii_lowercase(),
                    None => String::new(),
                }
            };
            crate::media::audio::decode_audio_with_decoders(&data, &ext, audio_decoders)
                .ok()
                .and_then(|pcm| {
                    if pcm.samples.is_empty() || pcm.channels == 0 || pcm.sample_rate == 0 {
                        None
                    } else {
                        Some(AudioData {
                            sample_rate: pcm.sample_rate,
                            channels: pcm.channels,
                            samples: Arc::new(
                                pcm.samples
                                    .into_iter()
                                    .map(|v| v as f32 / 32768.0)
                                    .collect(),
                            ),
                        })
                    }
                })
        });

        let video_duration_from_packets = video_packets
            .iter()
            .map(|p| p.pts_ms.max(p.dts_ms) + p.duration_ms.max(0.0))
            .fold(0.0f64, f64::max);
        let mut duration_ms = if video_stream.duration_ms > 0.0 {
            video_stream.duration_ms
        } else if video_duration_from_packets > 0.0 {
            video_duration_from_packets
        } else {
            demuxer_duration
        };
        if duration_ms <= 0.0 {
            duration_ms = demuxer_duration;
        }
        let total_time_ms = if demuxer_duration > 0.0 {
            demuxer_duration.max(duration_ms)
        } else {
            duration_ms
        };
        let mut fps = video_stream.fps();
        if fps <= 0.0 && duration_ms > 0.0 && !video_packets.is_empty() {
            fps = video_packets.len() as f64 * 1000.0 / duration_ms;
        }
        if fps <= 0.0 {
            fps = 25.0;
        }
        let info = MovieInfo {
            width: video_stream.width.max(0) as u32,
            height: video_stream.height.max(0) as u32,
            fps,
            total_time_ms: total_time_ms.round() as i64,
            duration_ms: duration_ms.round() as i64,
            sample_count: video_packets.len(),
        };
        Ok(VideoPlayer {
            data,
            info,
            video_stream,
            video_packets,
            next_packet: 0,
            video_decoder: Some(video_decoder),
            decoded: BTreeMap::new(),
            drained: false,
            last_presented_pts: None,
            audio,
            failed: false,
        })
    }

    pub fn reset(&mut self) {
        self.video_decoder = movie::create_movie_decoder(&self.video_stream);
        self.decoded.clear();
        self.next_packet = 0;
        self.drained = false;
        self.last_presented_pts = None;
        self.failed = false;
    }

    fn pump_decoded_into(
        decoder: &mut Option<Box<dyn MovieDecoder>>,
        decoded: &mut BTreeMap<i64, VideoFrame>,
    ) {
        let Some(dec) = decoder.as_mut() else {
            return;
        };
        while let Some(frame) = dec.receive() {
            if let MovieFrame::Video(v) = frame {
                let key = v.pts_ms.round() as i64;
                decoded.entry(key).or_insert(v);
            }
        }
    }

    /// Decode ahead far enough and return the frame for `target_ms`, if a new
    /// display frame has been reached.
    pub fn present_at(&mut self, target_ms: i64) -> Option<(i64, VideoFrame)> {
        let target = target_ms.max(0);
        loop {
            Self::pump_decoded_into(&mut self.video_decoder, &mut self.decoded);
            let has_beyond = self
                .decoded
                .range((
                    std::ops::Bound::Excluded(target),
                    std::ops::Bound::Unbounded,
                ))
                .next()
                .is_some();
            if has_beyond {
                break;
            }
            if self.next_packet >= self.video_packets.len() {
                if !self.drained {
                    self.drained = true;
                    if let Some(dec) = self.video_decoder.as_mut() {
                        dec.drain();
                    }
                    Self::pump_decoded_into(&mut self.video_decoder, &mut self.decoded);
                }
                break;
            }
            {
                let pkt = &self.video_packets[self.next_packet];
                for _ in 0..5 {
                    let ok = match self.video_decoder.as_mut() {
                        Some(d) => d.feed(pkt).unwrap_or(true),
                        None => true,
                    };
                    Self::pump_decoded_into(&mut self.video_decoder, &mut self.decoded);
                    if ok {
                        break;
                    }
                }
            }
            self.next_packet += 1;
        }
        let key = match self.decoded.range(..=target).next_back().map(|(k, _)| *k) {
            Some(k) => k,
            None => {
                if self.last_presented_pts.is_none() {
                    *self.decoded.keys().next()?
                } else {
                    return None;
                }
            }
        };
        if let Some(last) = self.last_presented_pts {
            if key <= last {
                return None;
            }
        }
        let frame = self.decoded.remove(&key)?;
        self.decoded.retain(|k, _| *k > key);
        self.last_presented_pts = Some(key);
        Some((key, frame))
    }
}

#[derive(Clone)]
pub struct OverlayVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct VideoOverlayState {
    pub window: Option<ObjId>,
    pub opened: bool,
    pub storage: String,
    pub status: String,
    pub mode: i64,
    pub visible: bool,
    pub looping: bool,
    pub left: i64,
    pub top: i64,
    pub width: i64,
    pub height: i64,
    pub original_width: i64,
    pub original_height: i64,
    pub fps: f64,
    pub number_of_frame: i64,
    pub total_time: i64,
    pub video_end_ms: i64,
    pub play_rate: f64,
    pub playing: bool,
    pub preparing: bool,
    pub start_ms: i64,
    pub base_pos: i64,
    pub segment_loop_start: i64,
    pub segment_loop_end: i64,
    pub period_event_frame: i64,
    pub period_fired: bool,
    pub last_frame: i64,
    pub audio_balance: i64,
    pub audio_volume: i64,
    pub number_of_audio_stream: i64,
    pub enabled_audio_stream: i64,
    pub number_of_video_stream: i64,
    pub enabled_video_stream: i64,
    pub mixing_movie_alpha: bool,
    pub mixing_movie_bg_color: i64,
    pub mixing_layer: Option<ObjId>,
    pub overlay_frame: Option<OverlayVideoFrame>,
    pub overlay_version: u64,
    pub layer1: Option<ObjId>,
    pub layer2: Option<ObjId>,
    pub player: Option<Arc<Mutex<VideoPlayer>>>,
    pub audio_voice: Option<u64>,
    pub contrast: i64,
    pub brightness: i64,
    pub hue: i64,
    pub saturation: i64,
    pub contrast_range_min: i64,
    pub contrast_range_max: i64,
    pub contrast_default: i64,
    pub contrast_step: i64,
    pub brightness_range_min: i64,
    pub brightness_range_max: i64,
    pub brightness_default: i64,
    pub brightness_step: i64,
    pub hue_range_min: i64,
    pub hue_range_max: i64,
    pub hue_default: i64,
    pub hue_step: i64,
    pub saturation_range_min: i64,
    pub saturation_range_max: i64,
    pub saturation_default: i64,
    pub saturation_step: i64,
}

impl Default for VideoOverlayState {
    fn default() -> Self {
        VideoOverlayState {
            window: None,
            opened: false,
            storage: String::new(),
            status: "unload".to_string(),
            mode: 0,
            visible: false,
            looping: false,
            left: 0,
            top: 0,
            width: 320,
            height: 240,
            original_width: 0,
            original_height: 0,
            fps: 0.0,
            number_of_frame: 0,
            total_time: 0,
            video_end_ms: 0,
            play_rate: 1.0,
            playing: false,
            preparing: false,
            start_ms: 0,
            base_pos: 0,
            segment_loop_start: -1,
            segment_loop_end: -1,
            period_event_frame: -1,
            period_fired: false,
            last_frame: 0,
            audio_balance: 0,
            audio_volume: 100000,
            number_of_audio_stream: 0,
            enabled_audio_stream: -1,
            number_of_video_stream: 1,
            enabled_video_stream: 0,
            mixing_movie_alpha: false,
            mixing_movie_bg_color: 0,
            mixing_layer: None,
            overlay_frame: None,
            overlay_version: 0,
            layer1: None,
            layer2: None,
            player: None,
            audio_voice: None,
            contrast: 10000,
            brightness: 0,
            hue: 0,
            saturation: 10000,
            contrast_range_min: 0,
            contrast_range_max: 20000,
            contrast_default: 10000,
            contrast_step: 1000,
            brightness_range_min: -10000,
            brightness_range_max: 10000,
            brightness_default: 0,
            brightness_step: 500,
            hue_range_min: -180,
            hue_range_max: 180,
            hue_default: 0,
            hue_step: 10,
            saturation_range_min: 0,
            saturation_range_max: 20000,
            saturation_default: 10000,
            saturation_step: 1000,
        }
    }
}

fn overlay_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut win = None;
    if let Some(v) = args.first() {
        if let Some(id) = v.as_object() {
            if vm.native_state::<WindowState>(id).is_ok() {
                win = Some(id);
            } else if vm.native_state::<VideoOverlayState>(id).is_err() {
                // Movie(owner) passes its owner (KAGWindow); accept windows only
                win = None;
            }
        }
    }
    let mut st = VideoOverlayState::default();
    st.window = win;
    if let Ok(slot) = vm.native_state_mut::<VideoOverlayState>(this) {
        *slot = st;
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().overlays.push(this);
    }
    Ok(Value::Void)
}

fn overlay_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn overlay_dispatch(
    vm: &mut Vm,
    this: ObjId,
    event: &str,
    fields: &[(&str, Value)],
) -> Result<(), TjsThrow> {
    let win = vm.native_state::<VideoOverlayState>(this).ok().and_then(|s| s.window);
    if let Some(w) = win {
        if vm.arena.get(w).is_some() {
            let _ = invoke_action(vm, w, event, this, fields);
        }
    }
    Ok(())
}

fn overlay_set_status(vm: &mut Vm, this: ObjId, s: &str) -> Result<(), TjsThrow> {
    let cur = vm.native_state::<VideoOverlayState>(this)?.status.clone();
    if cur == s {
        return Ok(());
    }
    vm.native_state_mut::<VideoOverlayState>(this)?.status = s.to_string();
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(
            Value::Object(this),
            "onStatusChanged",
            vec![Value::string(s)],
        )?;
    }
    Ok(())
}

fn overlay_now(vm: &mut Vm) -> i64 {
    host_handle(vm).map(|h| h.borrow().tick_ms()).unwrap_or(0)
}

fn overlay_current_pos(st: &VideoOverlayState, now: i64) -> i64 {
    if st.playing {
        let rate = if st.play_rate <= 0.0 { 1.0 } else { st.play_rate };
        st.base_pos + ((now - st.start_ms) as f64 * rate) as i64
    } else {
        st.base_pos
    }
}

fn stop_audio(vm: &mut Vm, this: ObjId) {
    let id = vm
        .native_state_mut::<VideoOverlayState>(this)
        .ok()
        .and_then(|st| st.audio_voice.take());
    if let Some(id) = id {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().audio.remove_voice(id);
        }
    }
}

fn start_audio(vm: &mut Vm, this: ObjId, pos_ms: i64) -> Result<(), TjsThrow> {
    stop_audio(vm, this);
    let (player, volume, balance) = {
        let st = vm.native_state::<VideoOverlayState>(this)?;
        (st.player.clone(), st.audio_volume, st.audio_balance)
    };
    let Some(player) = player else {
        return Ok(());
    };
    let p = player.lock().unwrap();
    let Some(a) = &p.audio else {
        return Ok(());
    };
    let start_frame = (pos_ms.max(0) as f64 / 1000.0 * a.sample_rate as f64).max(0.0);
    let voice = Voice {
        pcm: crate::media::audio_engine::PcmData::F32(a.samples.clone()),
        channels: a.channels,
        sample_rate: a.sample_rate,
        pos: start_frame,
        playing: true,
        paused: false,
        looping: false,
        loop_start: 0.0,
        loop_end: 0.0,
        volume: (volume as f32 / 100000.0).clamp(0.0, 1.0),
        pan: (balance as f32 / 100000.0).clamp(-1.0, 1.0),
        rate: 1.0,
        finished: false,
    };
    let id = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let mut hb = h.borrow_mut();
        hb.audio.add_voice(voice)
    };
    vm.native_state_mut::<VideoOverlayState>(this)?.audio_voice = Some(id);
    Ok(())
}

fn apply_frame_to_layers(
    vm: &mut Vm,
    l1: Option<ObjId>,
    l2: Option<ObjId>,
    frame: VideoFrame,
) {
    let w = frame.width as i64;
    let h = frame.height as i64;
    let mut pixels = Some(frame.rgba);
    let mut ids: Vec<ObjId> = Vec::new();
    for id in [l1, l2].into_iter().flatten() {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut first: Option<ObjId> = None;
    for id in ids {
        if pixels.is_some() {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                let px = pixels.take().unwrap_or_default();
                ls.image_width = w;
                ls.image_height = h;
                ls.width = w;
                ls.height = h;
                ls.pixels = px;
                ls.touch_image();
                first = Some(id);
            }
        } else if let Some(src_id) = first {
            let copy = vm
                .native_state::<LayerState>(src_id)
                .ok()
                .map(|src| src.pixels.clone());
            if let Some(copy) = copy {
                if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                    ls.image_width = w;
                    ls.image_height = h;
                    ls.width = w;
                    ls.height = h;
                    ls.pixels = copy;
                    ls.touch_image();
                }
            }
        }
    }
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn overlay_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    overlay_close(vm, this, &[])?;
    let bytes = crate::main::plugin::storage_read_vm(vm, &name)
        .ok_or_else(|| TjsThrow::error(format!("storage '{}' was not found", name)))?;
    let audio_decoders = host_handle(vm)
        .map(|h| h.borrow().storage.audio_decoders().to_vec())
        .unwrap_or_default();
    let player = VideoPlayer::open(bytes, &name, &audio_decoders).map_err(TjsThrow::error)?;
    let (w, hgt, fps, dur, video_end) = (
        player.info.width as i64,
        player.info.height as i64,
        player.info.fps,
        player.info.total_time_ms,
        player.info.duration_ms,
    );
    let frames = player.info.sample_count as i64;
    let num_audio = if player.audio.is_some() { 1 } else { 0 };
    let now = overlay_now(vm);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.opened = true;
    st.storage = name;
    st.original_width = w;
    st.original_height = hgt;
    st.fps = fps;
    st.number_of_frame = frames;
    st.total_time = dur;
    st.video_end_ms = video_end;
    st.base_pos = 0;
    st.start_ms = now;
    st.playing = false;
    st.preparing = false;
    st.visible = true;
    st.period_fired = false;
    st.last_frame = 0;
    st.number_of_audio_stream = num_audio;
    st.enabled_audio_stream = if num_audio > 0 { 0 } else { -1 };
    st.overlay_frame = None;
    st.player = Some(Arc::new(Mutex::new(player)));
    st.audio_voice = None;
    overlay_set_status(vm, this, "stop")?;
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

fn reset_player(vm: &mut Vm, this: ObjId) {
    if let Ok(st) = vm.native_state::<VideoOverlayState>(this) {
        if let Some(p) = st.player.clone() {
            if let Ok(mut p) = p.lock() {
                p.reset();
            }
        }
    }
}

fn overlay_play(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let now = overlay_now(vm);
    let (opened, pos) = {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        if !st.opened {
            return Ok(Value::Void);
        }
        let pos = overlay_current_pos(&st, now).max(0);
        st.playing = true;
        st.start_ms = now;
        st.preparing = false;
        (true, pos)
    };
    if opened {
        overlay_set_status(vm, this, "play")?;
        start_audio(vm, this, pos)?;
    }
    Ok(Value::Void)
}

fn overlay_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    if !vm.native_state::<VideoOverlayState>(this)?.opened {
        return Ok(Value::Void);
    }
    stop_audio(vm, this);
    {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        st.playing = false;
        st.preparing = false;
        st.base_pos = 0;
        st.start_ms = 0;
        st.last_frame = 0;
        st.overlay_frame = None;
    }
    reset_player(vm, this);
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    overlay_set_status(vm, this, "stop")?;
    Ok(Value::Void)
}

fn overlay_close(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    stop_audio(vm, this);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    let was_unload = st.status == "unload";
    st.opened = false;
    st.playing = false;
    st.preparing = false;
    st.base_pos = 0;
    st.start_ms = 0;
    st.storage.clear();
    st.original_width = 0;
    st.original_height = 0;
    st.number_of_frame = 0;
    st.total_time = 0;
    st.video_end_ms = 0;
    st.fps = 0.0;
    st.visible = false;
    st.number_of_audio_stream = 0;
    st.enabled_audio_stream = -1;
    st.overlay_frame = None;
    st.player = None;
    st.audio_voice = None;
    st.status = "unload".to_string();
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    if !was_unload && vm.arena.get(this).is_some() {
        let _ = overlay_set_status_force(vm, this, "unload")?;
    }
    Ok(Value::Void)
}

fn overlay_set_status_force(vm: &mut Vm, this: ObjId, s: &str) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.status = s.to_string();
    if vm.arena.get(this).is_some() {
        let _ = vm.call_method(Value::Object(this), "onStatusChanged", vec![Value::string(s)])?;
    }
    Ok(())
}

fn overlay_pause(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let now = overlay_now(vm);
    {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        if !st.opened {
            return Ok(Value::Void);
        }
        let pos = overlay_current_pos(&st, now);
        st.base_pos = pos;
        st.playing = false;
        st.start_ms = now;
    }
    stop_audio(vm, this);
    overlay_set_status(vm, this, "pause")?;
    Ok(Value::Void)
}

fn overlay_rewind(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let now = overlay_now(vm);
    stop_audio(vm, this);
    {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        st.base_pos = 0;
        st.start_ms = now;
        st.last_frame = 0;
        st.period_fired = false;
        if st.mode != 1 {
            st.overlay_frame = None;
        }
    }
    reset_player(vm, this);
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(Value::Void)
}

fn overlay_prepare(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (mode, opened) = {
        let st = vm.native_state::<VideoOverlayState>(this)?;
        (st.mode, st.opened)
    };
    if mode == 1 && opened {
        overlay_pause(vm, this, &[])?;
        overlay_rewind(vm, this, &[])?;
        let now = overlay_now(vm);
        {
            let st = vm.native_state_mut::<VideoOverlayState>(this)?;
            st.preparing = true;
            st.playing = true;
            st.start_ms = now;
        }
        overlay_set_status(vm, this, "play")?;
    }
    Ok(Value::Void)
}

fn overlay_set_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let l = arg_i64(args, 0);
    let t = arg_i64(args, 1);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode == 1 {
        let (l1, l2) = (st.layer1, st.layer2);
        if let Some(id) = l1 {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                ls.left = l;
                ls.top = t;
            }
        }
        if let Some(id) = l2 {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                ls.left = l;
                ls.top = t;
            }
        }
    } else {
        st.left = l;
        st.top = t;
    }
    Ok(Value::Void)
}

fn overlay_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let w = arg_i64(args, 0);
    let h = arg_i64(args, 1);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode != 1 {
        st.width = w;
        st.height = h;
    }
    Ok(Value::Void)
}

fn overlay_set_bounds(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 4 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let l = arg_i64(args, 0);
    let t = arg_i64(args, 1);
    let w = arg_i64(args, 2);
    let h = arg_i64(args, 3);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode != 1 {
        st.left = l;
        st.top = t;
        st.width = w;
        st.height = h;
    }
    Ok(Value::Void)
}

fn overlay_set_segment_loop(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.segment_loop_start = arg_i64(args, 0);
    st.segment_loop_end = arg_i64(args, 1);
    Ok(Value::Void)
}
fn overlay_cancel_segment_loop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.segment_loop_start = -1;
    st.segment_loop_end = -1;
    Ok(Value::Void)
}
fn overlay_set_period_event(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let f = if args.is_empty() { -1 } else { arg_i64(args, 0) };
    let cur = {
        let st = vm.native_state::<VideoOverlayState>(this)?;
        if st.fps > 0.0 {
            (st.base_pos as f64 * st.fps / 1000.0) as i64
        } else {
            0
        }
    };
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.period_event_frame = f;
    st.period_fired = f >= 0 && f <= cur;
    Ok(Value::Void)
}
fn overlay_cancel_period_event(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.period_event_frame = -1;
    st.period_fired = false;
    Ok(Value::Void)
}
fn overlay_select_audio_stream(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.enabled_audio_stream = arg_i64(args, 0);
    Ok(Value::Void)
}
fn overlay_set_mixing_layer(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let layer = args[0].as_object();
    if let Some(id) = layer {
        if vm.native_state::<LayerState>(id).is_err() {
            return Err(TjsThrow::error("please specify a layer"));
        }
    }
    vm.native_state_mut::<VideoOverlayState>(this)?.mixing_layer = layer;
    Ok(Value::Void)
}
fn overlay_reset_mixing_layer(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.mixing_layer = None;
    Ok(Value::Void)
}

fn overlay_on_status_changed(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let s = arg_str(args, 0);
    overlay_dispatch(vm, this, "onStatusChanged", &[("status", Value::string(s))])?;
    Ok(Value::Void)
}
fn overlay_on_callback_command(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    overlay_dispatch(
        vm,
        this,
        "onCallbackCommand",
        &[("command", arg(args, 0)), ("arg", arg(args, 1))],
    )?;
    Ok(Value::Void)
}
fn overlay_on_period(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    overlay_dispatch(vm, this, "onPeriod", &[("reason", arg(args, 0))])?;
    Ok(Value::Void)
}
fn overlay_on_frame_update(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    overlay_dispatch(vm, this, "onFrameUpdate", &[("frame", arg(args, 0))])?;
    Ok(Value::Void)
}

// properties

impl tjs2::NativeState for VideoOverlayState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(id) = self.window {
            out.push(id);
        }
        if let Some(id) = self.mixing_layer {
            out.push(id);
        }
        if let Some(id) = self.layer1 {
            out.push(id);
        }
        if let Some(id) = self.layer2 {
            out.push(id);
        }
    }
}

fn ov_get_position(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let now = overlay_now(vm);
    let st = vm.native_state::<VideoOverlayState>(this)?;
    Ok(Value::Integer(overlay_current_pos(st, now).max(0)))
}
fn ov_set_position(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let pos = tjs2::ops::to_integer(&val).max(0);
    let now = overlay_now(vm);
    let playing;
    {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        st.base_pos = pos;
        st.start_ms = now;
        st.last_frame = if st.fps > 0.0 {
            (pos as f64 * st.fps / 1000.0) as i64
        } else {
            0
        };
        let cur_frame = st.last_frame;
        st.period_fired = st.period_event_frame >= 0 && st.period_event_frame <= cur_frame;
        playing = st.playing;
    }
    reset_player(vm, this);
    stop_audio(vm, this);
    if playing {
        start_audio(vm, this, pos)?;
    }
    Ok(())
}

fn ov_get_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.left))
}
fn ov_set_left(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let l = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode == 1 {
        let (l1, l2) = (st.layer1, st.layer2);
        for id in [l1, l2].into_iter().flatten() {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                ls.left = l;
            }
        }
    } else {
        st.left = l;
    }
    Ok(())
}
fn ov_get_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.top))
}
fn ov_set_top(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let t = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode == 1 {
        let (l1, l2) = (st.layer1, st.layer2);
        for id in [l1, l2].into_iter().flatten() {
            if let Ok(ls) = vm.native_state_mut::<LayerState>(id) {
                ls.top = t;
            }
        }
    } else {
        st.top = t;
    }
    Ok(())
}
fn ov_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.width))
}
fn ov_set_width(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode != 1 {
        st.width = tjs2::ops::to_integer(&val);
    }
    Ok(())
}
fn ov_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.height))
}
fn ov_set_height(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.mode != 1 {
        st.height = tjs2::ops::to_integer(&val);
    }
    Ok(())
}
fn ov_get_original_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.original_width))
}
fn ov_get_original_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.original_height))
}
fn ov_get_visible(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<VideoOverlayState>(this)?.visible))
}
fn ov_set_visible(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    vm.native_state_mut::<VideoOverlayState>(this)?.visible = b;
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
    Ok(())
}
fn ov_get_loop(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<VideoOverlayState>(this)?.looping))
}
fn ov_set_loop(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.looping = tjs2::ops::truthy(&val);
    Ok(())
}
fn ov_get_frame(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let now = overlay_now(vm);
    let st = vm.native_state::<VideoOverlayState>(this)?;
    let pos = overlay_current_pos(st, now).max(0);
    let frame = if st.fps > 0.0 {
        (pos as f64 * st.fps / 1000.0) as i64
    } else {
        0
    };
    Ok(Value::Integer(frame))
}
fn ov_set_frame(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let frame = tjs2::ops::to_integer(&val).max(0);
    let now = overlay_now(vm);
    let (playing, pos);
    {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        if st.fps > 0.0 {
            st.base_pos = (frame as f64 * 1000.0 / st.fps) as i64;
        }
        st.start_ms = now;
        st.last_frame = frame;
        st.period_fired = st.period_event_frame >= 0 && st.period_event_frame <= frame;
        playing = st.playing;
        pos = st.base_pos;
    }
    reset_player(vm, this);
    stop_audio(vm, this);
    if playing {
        start_audio(vm, this, pos)?;
    }
    Ok(())
}
fn ov_get_fps(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<VideoOverlayState>(this)?.fps))
}
fn ov_get_number_of_frame(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.number_of_frame))
}
fn ov_get_total_time(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.total_time))
}
fn ov_get_layer1(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<VideoOverlayState>(this)?.layer1 {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}
fn ov_set_layer1(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let id = set_layer_prop(vm, this, val, true)?;
    vm.native_state_mut::<VideoOverlayState>(this)?.layer1 = id;
    Ok(())
}
fn ov_get_layer2(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<VideoOverlayState>(this)?.layer2 {
        Some(id) => Ok(Value::Object(id)),
        None => Ok(Value::Void),
    }
}
fn ov_set_layer2(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let id = set_layer_prop(vm, this, val, false)?;
    vm.native_state_mut::<VideoOverlayState>(this)?.layer2 = id;
    Ok(())
}
fn set_layer_prop(vm: &mut Vm, _this: ObjId, val: Value, _primary: bool) -> Result<Option<ObjId>, TjsThrow> {
    if val.is_void() || val.is_null() {
        return Ok(None);
    }
    let id = val
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a layer"))?;
    if vm.native_state::<LayerState>(id).is_err() {
        return Err(TjsThrow::error("please specify a layer"));
    }
    Ok(Some(id))
}
fn ov_get_mode(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.mode))
}
fn ov_set_mode(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let m = tjs2::ops::to_integer(&val);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if !st.opened {
        st.mode = m;
    }
    Ok(())
}
fn ov_get_play_rate(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(vm.native_state::<VideoOverlayState>(this)?.play_rate))
}
fn ov_set_play_rate(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let rate = tjs2::ops::to_real(&val);
    let now = overlay_now(vm);
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    if st.playing {
        let cur = overlay_current_pos(&st, now).max(0);
        st.base_pos = cur;
    }
    st.start_ms = now;
    st.play_rate = rate;
    Ok(())
}
fn ov_get_seg_start(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.segment_loop_start))
}
fn ov_set_seg_start(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.segment_loop_start = tjs2::ops::to_integer(&val);
    Ok(())
}
fn ov_get_seg_end(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.segment_loop_end))
}
fn ov_set_seg_end(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.segment_loop_end = tjs2::ops::to_integer(&val);
    Ok(())
}
fn ov_get_period_frame(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.period_event_frame))
}
fn ov_set_period_frame(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let f = tjs2::ops::to_integer(&val);
    let cur_frame = {
        let now = overlay_now(vm);
        let st = vm.native_state::<VideoOverlayState>(this)?;
        let pos = overlay_current_pos(st, now).max(0);
        if st.fps > 0.0 { (pos as f64 * st.fps / 1000.0) as i64 } else { 0 }
    };
    let st = vm.native_state_mut::<VideoOverlayState>(this)?;
    st.period_event_frame = f;
    st.period_fired = f >= 0 && f <= cur_frame;
    Ok(())
}
fn ov_get_audio_balance(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.audio_balance))
}
fn ov_set_audio_balance(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let vid = {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        st.audio_balance = v;
        st.audio_voice
    };
    if let (Some(id), Some(h)) = (vid, host_handle(vm)) {
        h.borrow().audio.with_voice(id, |voice| {
            voice.pan = (v as f32 / 100000.0).clamp(-1.0, 1.0);
        });
    }
    Ok(())
}
fn ov_get_audio_volume(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.audio_volume))
}
fn ov_set_audio_volume(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    let vid = {
        let st = vm.native_state_mut::<VideoOverlayState>(this)?;
        st.audio_volume = v;
        st.audio_voice
    };
    if let (Some(id), Some(h)) = (vid, host_handle(vm)) {
        h.borrow().audio.with_voice(id, |voice| {
            voice.volume = (v as f32 / 100000.0).clamp(0.0, 1.0);
        });
    }
    Ok(())
}
fn ov_get_num_audio(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.number_of_audio_stream))
}
fn ov_get_enabled_audio(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.enabled_audio_stream))
}
fn ov_set_enabled_audio(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.enabled_audio_stream = tjs2::ops::to_integer(&val);
    Ok(())
}
fn ov_get_num_video(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.number_of_video_stream))
}
fn ov_get_enabled_video(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.enabled_video_stream))
}
fn ov_set_enabled_video(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.enabled_video_stream = tjs2::ops::to_integer(&val);
    Ok(())
}
fn ov_get_mixing_alpha(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<VideoOverlayState>(this)?.mixing_movie_alpha))
}
fn ov_set_mixing_alpha(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.mixing_movie_alpha = tjs2::ops::truthy(&val);
    Ok(())
}
fn ov_get_mixing_bg(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.mixing_movie_bg_color))
}
fn ov_set_mixing_bg(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<VideoOverlayState>(this)?.mixing_movie_bg_color = tjs2::ops::to_integer(&val);
    Ok(())
}

macro_rules! ov_adjust_prop {
    ($g:ident, $s:ident, $f:ident, $minf:ident, $maxf:ident) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.$f))
        }
        fn $s(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
            let st = vm.native_state_mut::<VideoOverlayState>(this)?;
            let v = tjs2::ops::to_integer(&val);
            st.$f = v.clamp(st.$minf, st.$maxf);
            Ok(())
        }
    };
}
ov_adjust_prop!(ov_get_contrast, ov_set_contrast, contrast, contrast_range_min, contrast_range_max);
ov_adjust_prop!(ov_get_brightness, ov_set_brightness, brightness, brightness_range_min, brightness_range_max);
ov_adjust_prop!(ov_get_hue, ov_set_hue, hue, hue_range_min, hue_range_max);
ov_adjust_prop!(ov_get_saturation, ov_set_saturation, saturation, saturation_range_min, saturation_range_max);

macro_rules! ov_ro_prop {
    ($g:ident, $f:ident) => {
        fn $g(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer(vm.native_state::<VideoOverlayState>(this)?.$f))
        }
    };
}
ov_ro_prop!(ov_get_contrast_min, contrast_range_min);
ov_ro_prop!(ov_get_contrast_max, contrast_range_max);
ov_ro_prop!(ov_get_contrast_def, contrast_default);
ov_ro_prop!(ov_get_contrast_step, contrast_step);
ov_ro_prop!(ov_get_brightness_min, brightness_range_min);
ov_ro_prop!(ov_get_brightness_max, brightness_range_max);
ov_ro_prop!(ov_get_brightness_def, brightness_default);
ov_ro_prop!(ov_get_brightness_step, brightness_step);
ov_ro_prop!(ov_get_hue_min, hue_range_min);
ov_ro_prop!(ov_get_hue_max, hue_range_max);
ov_ro_prop!(ov_get_hue_def, hue_default);
ov_ro_prop!(ov_get_hue_step, hue_step);
ov_ro_prop!(ov_get_saturation_min, saturation_range_min);
ov_ro_prop!(ov_get_saturation_max, saturation_range_max);
ov_ro_prop!(ov_get_saturation_def, saturation_default);
ov_ro_prop!(ov_get_saturation_step, saturation_step);

native_class! {
    class VideoOverlayImpl: VIDEO_OVERLAY_CLASS {
        name: "VideoOverlay";
        state: VideoOverlayState;
        construct: overlay_construct;
        members: {
            (method "finalize" => overlay_noop),
            (method "open" => overlay_open),
            (method "play" => overlay_play),
            (method "stop" => overlay_stop),
            (method "close" => overlay_close),
            (method "setPos" => overlay_set_pos),
            (method "setSize" => overlay_set_size),
            (method "setBounds" => overlay_set_bounds),
            (method "pause" => overlay_pause),
            (method "rewind" => overlay_rewind),
            (method "prepare" => overlay_prepare),
            (method "setSegmentLoop" => overlay_set_segment_loop),
            (method "cancelSegmentLoop" => overlay_cancel_segment_loop),
            (method "setPeriodEvent" => overlay_set_period_event),
            (method "cancelPeriodEvent" => overlay_cancel_period_event),
            (method "selectAudioStream" => overlay_select_audio_stream),
            (method "setMixingLayer" => overlay_set_mixing_layer),
            (method "resetMixingLayer" => overlay_reset_mixing_layer),
            (method "onStatusChanged" => overlay_on_status_changed),
            (method "onCallbackCommand" => overlay_on_callback_command),
            (method "onPeriod" => overlay_on_period),
            (method "onFrameUpdate" => overlay_on_frame_update),
            (getter "position" => ov_get_position),
            (setter "position" => ov_set_position),
            (getter "left" => ov_get_left),
            (setter "left" => ov_set_left),
            (getter "top" => ov_get_top),
            (setter "top" => ov_set_top),
            (getter "width" => ov_get_width),
            (setter "width" => ov_set_width),
            (getter "height" => ov_get_height),
            (setter "height" => ov_set_height),
            (getter "originalWidth" => ov_get_original_width),
            (getter "originalHeight" => ov_get_original_height),
            (getter "visible" => ov_get_visible),
            (setter "visible" => ov_set_visible),
            (getter "loop" => ov_get_loop),
            (setter "loop" => ov_set_loop),
            (getter "frame" => ov_get_frame),
            (setter "frame" => ov_set_frame),
            (getter "fps" => ov_get_fps),
            (getter "numberOfFrame" => ov_get_number_of_frame),
            (getter "totalTime" => ov_get_total_time),
            (getter "layer1" => ov_get_layer1),
            (setter "layer1" => ov_set_layer1),
            (getter "layer2" => ov_get_layer2),
            (setter "layer2" => ov_set_layer2),
            (getter "mode" => ov_get_mode),
            (setter "mode" => ov_set_mode),
            (getter "playRate" => ov_get_play_rate),
            (setter "playRate" => ov_set_play_rate),
            (getter "segmentLoopStartFrame" => ov_get_seg_start),
            (setter "segmentLoopStartFrame" => ov_set_seg_start),
            (getter "segmentLoopEndFrame" => ov_get_seg_end),
            (setter "segmentLoopEndFrame" => ov_set_seg_end),
            (getter "periodEventFrame" => ov_get_period_frame),
            (setter "periodEventFrame" => ov_set_period_frame),
            (getter "audioBalance" => ov_get_audio_balance),
            (setter "audioBalance" => ov_set_audio_balance),
            (getter "audioVolume" => ov_get_audio_volume),
            (setter "audioVolume" => ov_set_audio_volume),
            (getter "numberOfAudioStream" => ov_get_num_audio),
            (getter "enabledAudioStream" => ov_get_enabled_audio),
            (setter "enabledAudioStream" => ov_set_enabled_audio),
            (getter "numberOfVideoStream" => ov_get_num_video),
            (getter "enabledVideoStream" => ov_get_enabled_video),
            (setter "enabledVideoStream" => ov_set_enabled_video),
            (getter "mixingMovieAlpha" => ov_get_mixing_alpha),
            (setter "mixingMovieAlpha" => ov_set_mixing_alpha),
            (getter "mixingMovieBGColor" => ov_get_mixing_bg),
            (setter "mixingMovieBGColor" => ov_set_mixing_bg),
            (getter "contrastRangeMin" => ov_get_contrast_min),
            (getter "contrastRangeMax" => ov_get_contrast_max),
            (getter "contrastDefaultValue" => ov_get_contrast_def),
            (getter "contrastStepSize" => ov_get_contrast_step),
            (getter "contrast" => ov_get_contrast),
            (setter "contrast" => ov_set_contrast),
            (getter "brightnessRangeMin" => ov_get_brightness_min),
            (getter "brightnessRangeMax" => ov_get_brightness_max),
            (getter "brightnessDefaultValue" => ov_get_brightness_def),
            (getter "brightnessStepSize" => ov_get_brightness_step),
            (getter "brightness" => ov_get_brightness),
            (setter "brightness" => ov_set_brightness),
            (getter "hueRangeMin" => ov_get_hue_min),
            (getter "hueRangeMax" => ov_get_hue_max),
            (getter "hueDefaultValue" => ov_get_hue_def),
            (getter "hueStepSize" => ov_get_hue_step),
            (getter "hue" => ov_get_hue),
            (setter "hue" => ov_set_hue),
            (getter "saturationRangeMin" => ov_get_saturation_min),
            (getter "saturationRangeMax" => ov_get_saturation_max),
            (getter "saturationDefaultValue" => ov_get_saturation_def),
            (getter "saturationStepSize" => ov_get_saturation_step),
            (getter "saturation" => ov_get_saturation),
            (setter "saturation" => ov_set_saturation),
        }
    }
}

/// Advance all VideoOverlay instances (clock-based playback, loops, period
/// events and end-of-stream status changes).
pub fn poll_video(vm: &mut Vm, now: i64) -> Result<(), TjsThrow> {
    crate::classes::layer_movie::poll_layer_movies(vm, now)?;
    let ids: Vec<ObjId> = match host_handle(vm) {
        Some(h) => {
            let mut hb = h.borrow_mut();
            let ids = hb.overlays.clone();
            hb.overlays.retain(|id| vm.arena.get(*id).is_some());
            ids
        }
        None => return Ok(()),
    };
    for id in ids {
        if vm.arena.get(id).is_none() {
            continue;
        }
        let snap = match vm.native_state::<VideoOverlayState>(id) {
            Ok(st) => {
                let pos = overlay_current_pos(st, now).max(0);
                (
                    st.opened,
                    st.playing,
                    st.preparing,
                    st.fps,
                    st.total_time,
                    st.video_end_ms,
                    st.number_of_frame,
                    st.looping,
                    st.segment_loop_start,
                    st.segment_loop_end,
                    st.period_event_frame,
                    st.period_fired,
                    st.mode,
                    st.player.clone(),
                    st.layer1,
                    st.layer2,
                    pos,
                )
            }
            Err(_) => continue,
        };
        let (
            opened,
            playing,
            preparing,
            fps,
            total_time,
            video_end_ms,
            total_frames,
            looping,
            seg_start,
            seg_end,
            period_frame,
            period_fired,
            mode,
            player,
            l1,
            l2,
            pos,
        ) = snap;
        if !opened || !playing {
            continue;
        }
        let cur_frame = if fps > 0.0 {
            (pos as f64 * fps / 1000.0) as i64
        } else {
            0
        };
        // segment loop
        if !preparing && seg_end > 0 && seg_end > seg_start && cur_frame >= seg_end {
            let start_ms = if fps > 0.0 {
                (seg_start as f64 * 1000.0 / fps) as i64
            } else {
                0
            };
            {
                let sm = vm.native_state_mut::<VideoOverlayState>(id)?;
                sm.base_pos = start_ms;
                sm.start_ms = now;
                sm.last_frame = seg_start;
            }
            reset_player(vm, id);
            stop_audio(vm, id);
            let _ = vm.call_method(Value::Object(id), "onPeriod", vec![Value::Integer(3)]);
            if mode == 1 {
                start_audio(vm, id, start_ms)?;
            }
            continue;
        }
        // end of stream: playback finishes when the video stream ends, even
        // when the container/audio tail is longer
        let end_ms = if video_end_ms > 0 { video_end_ms } else { total_time };
        let ended = if end_ms > 0 {
            pos >= end_ms
        } else if total_frames > 0 && fps > 0.0 {
            cur_frame >= total_frames
        } else {
            false
        };
        if ended {
            if looping {
                {
                    let sm = vm.native_state_mut::<VideoOverlayState>(id)?;
                    sm.base_pos = 0;
                    sm.start_ms = now;
                    sm.last_frame = 0;
                    sm.period_fired = false;
                }
                reset_player(vm, id);
                stop_audio(vm, id);
                let _ = vm.call_method(Value::Object(id), "onPeriod", vec![Value::Integer(0)]);
                if mode == 1 {
                    start_audio(vm, id, 0)?;
                }
            } else {
                {
                    let sm = vm.native_state_mut::<VideoOverlayState>(id)?;
                    sm.playing = false;
                    sm.preparing = false;
                    sm.base_pos = 0;
                    sm.start_ms = 0;
                }
                reset_player(vm, id);
                stop_audio(vm, id);
                overlay_set_status(vm, id, "stop")?;
                if mode != 1 {
                    if let Ok(sm) = vm.native_state_mut::<VideoOverlayState>(id) {
                        sm.overlay_frame = None;
                    }
                    if let Some(h) = host_handle(vm) {
                        h.borrow_mut().need_render = true;
                    }
                }
            }
            continue;
        }
        if let Some(player_arc) = player {
            let presented = {
                let mut p = player_arc.lock().unwrap();
                p.present_at(pos)
            };
            if let Some((_pts, frame)) = presented {
                if mode == 1 && (l1.is_some() || l2.is_some()) {
                    apply_frame_to_layers(vm, l1, l2, frame);
                    // Script movie classes (GFX MovieControlLayer, Movie with
                    // layerResizeMode) copy the decoded image onto the visible
                    // layer from here, so the reference engine fires the frame
                    // update event right after assigning the layer bitmaps.
                    let _ = vm.call_method(
                        Value::Object(id),
                        "onFrameUpdate",
                        vec![Value::Integer(cur_frame)],
                    );
                } else if mode != 1 {
                    let ov = OverlayVideoFrame {
                        width: frame.width,
                        height: frame.height,
                        rgba: frame.rgba,
                    };
                    if let Ok(sm) = vm.native_state_mut::<VideoOverlayState>(id) {
                        sm.overlay_frame = Some(ov);
                        sm.overlay_version = sm.overlay_version.wrapping_add(1);
                    }
                    if let Some(h) = host_handle(vm) {
                        h.borrow_mut().need_render = true;
                    }
                    if mode == 2 {
                        let _ = vm.call_method(
                            Value::Object(id),
                            "onFrameUpdate",
                            vec![Value::Integer(cur_frame)],
                        );
                    }
                }
                if preparing {
                    let _ = vm.call_method(Value::Object(id), "onPeriod", vec![Value::Integer(2)]);
                    overlay_pause(vm, id, &[])?;
                    overlay_rewind(vm, id, &[])?;
                    vm.native_state_mut::<VideoOverlayState>(id)?.preparing = false;
                    continue;
                }
            }
        }
        // period event
        if period_frame >= 0 && !period_fired && cur_frame >= period_frame {
            {
                let sm = vm.native_state_mut::<VideoOverlayState>(id)?;
                sm.period_fired = true;
                sm.period_event_frame = -1;
            }
            let _ = vm.call_method(Value::Object(id), "onPeriod", vec![Value::Integer(1)]);
        }
        {
            let sm = vm.native_state_mut::<VideoOverlayState>(id)?;
            if sm.last_frame != cur_frame {
                sm.last_frame = cur_frame;
            }
        }
    }
    Ok(())
}
