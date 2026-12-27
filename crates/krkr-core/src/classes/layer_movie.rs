//! Layer-local movie playback backing the `layerExMovie.dll` plugin methods
//! (`openMovie` / `startMovie` / `stopMovie` / `isPlayingMovie`).

use std::sync::{Arc, Mutex};

use tjs2::{ObjId, TjsThrow, Value, Vm};

use crate::classes::layer_core::LayerState;
use crate::classes::video::VideoPlayer;
use crate::main::host::{arg_bool, arg_str, host_handle};
use crate::media::audio_engine::Voice;
use crate::media::movie::VideoFrame;
use crate::render::layer_blend::{LT_ALPHA, LT_OPAQUE};

#[derive(Clone)]
pub struct LayerMovieState {
    pub player: Arc<Mutex<VideoPlayer>>,
    pub storage: String,
    pub loop_play: bool,
    pub alpha: bool,
    pub playing: bool,
    pub width: u32,
    pub height: u32,
    pub video_end_ms: i64,
    pub total_time_ms: i64,
    pub start_ms: i64,
    pub audio_voice: Option<u64>,
}

fn movie_now(vm: &Vm) -> i64 {
    host_handle(vm)
        .map(|h| h.borrow().tick_ms())
        .unwrap_or(0)
}

fn mark_render(vm: &mut Vm) {
    if let Some(h) = host_handle(vm) {
        h.borrow_mut().need_render = true;
    }
}

fn stop_movie_audio(vm: &mut Vm, layer: ObjId) {
    let voice = vm
        .native_state_mut::<LayerState>(layer)
        .ok()
        .and_then(|st| st.movie.as_mut().and_then(|m| m.audio_voice.take()));
    if let Some(id) = voice {
        if let Some(h) = host_handle(vm) {
            h.borrow_mut().audio.remove_voice(id);
        }
    }
}

fn start_movie_audio(vm: &mut Vm, layer: ObjId, pos_ms: i64) -> Result<(), TjsThrow> {
    stop_movie_audio(vm, layer);
    let player = match vm.native_state::<LayerState>(layer) {
        Ok(st) => st.movie.as_ref().map(|m| m.player.clone()),
        Err(_) => None,
    };
    let Some(player) = player else {
        return Ok(());
    };
    let voice = {
        let p = player.lock().unwrap();
        let Some(a) = &p.audio else {
            return Ok(());
        };
        let start_frame = (pos_ms.max(0) as f64 / 1000.0 * a.sample_rate as f64).max(0.0);
        Voice {
            pcm: crate::media::audio_engine::PcmData::F32(a.samples.clone()),
            channels: a.channels,
            sample_rate: a.sample_rate,
            pos: start_frame,
            playing: true,
            paused: false,
            looping: false,
            loop_start: 0.0,
            loop_end: 0.0,
            volume: 1.0,
            pan: 0.0,
            rate: 1.0,
            finished: false,
        }
    };
    let id = {
        let h = host_handle(vm).ok_or_else(|| TjsThrow::error("host not available"))?;
        let mut hb = h.borrow_mut();
        hb.audio.add_voice(voice)
    };
    if let Ok(st) = vm.native_state_mut::<LayerState>(layer) {
        if let Some(m) = st.movie.as_mut() {
            m.audio_voice = Some(id);
        }
    }
    Ok(())
}

fn call_movie_callback(vm: &mut Vm, layer: ObjId, name: &str) -> Result<(), TjsThrow> {
    if vm.has_member(layer, name)? {
        let f = vm.get_property(layer, name)?;
        if !f.is_void() && !f.is_null() {
            let _ = vm.call_value(f, Some(layer), Vec::new())?;
        }
    }
    Ok(())
}

fn apply_movie_frame(vm: &mut Vm, layer: ObjId, alpha: bool, frame: VideoFrame) {
    let fw = frame.width as i64;
    let fh = frame.height as i64;
    if let Ok(mut st) = vm.native_state_mut::<LayerState>(layer) {
        let dw = st.image_width.max(0);
        let dh = st.image_height.max(0);
        if dw > 0 && dh > 0 && fw > 0 && fh > 0 {
            let dst_w = if alpha { (fw / 2).max(1) } else { fw };
            let dst_h = fh;
            if dw == dst_w && dh == dst_h {
                if st.pixels.len() == (dw * dh * 4) as usize {
                    let n = (dw * dh * 4) as usize;
                    if frame.rgba.len() >= n {
                        st.pixels.copy_from_slice(&frame.rgba[..n]);
                    }
                }
            } else {
                let cw = dw.min(dst_w) as usize;
                let ch = dh.min(dst_h) as usize;
                let src_stride = fw as usize * 4;
                let dst_stride = dw as usize * 4;
                if frame.rgba.len() >= src_stride * fh as usize
                    && st.pixels.len() >= dst_stride * dh as usize
                {
                    for y in 0..ch {
                        let si = y * src_stride;
                        let di = y * dst_stride;
                        let n = cw * 4;
                        if si + n <= frame.rgba.len() && di + n <= st.pixels.len() {
                            st.pixels[di..di + n].copy_from_slice(&frame.rgba[si..si + n]);
                        }
                    }
                }
            }
            st.touch_image();
        }
    }
    mark_render(vm);
}

pub fn layer_movie_open(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let name = arg_str(args, 0);
    let alpha = arg_bool(args, 1);
    // Clear any previously opened movie without firing callbacks.
    stop_movie_audio(vm, this);
    if let Ok(mut st) = vm.native_state_mut::<LayerState>(this) {
        st.movie = None;
    }
    let bytes = crate::main::plugin::storage_read_vm(vm, &name);
    let Some(bytes) = bytes else {
        eprintln!("[layerExMovie] {}: file not found", name);
        return Ok(Value::Void);
    };
    let audio_decoders = host_handle(vm)
        .map(|h| h.borrow().storage.audio_decoders().to_vec())
        .unwrap_or_default();
    let player = match VideoPlayer::open(bytes, &name, &audio_decoders) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[layerExMovie] {}: {}", name, e);
            return Ok(Value::Void);
        }
    };
    let fw = player.info.width as i64;
    let fh = player.info.height as i64;
    let dst_w = if alpha { (fw / 2).max(1) } else { fw };
    let dst_h = fh;
    let video_end = if player.info.duration_ms > 0 {
        player.info.duration_ms
    } else {
        player.info.total_time_ms
    };
    let total_time = player.info.total_time_ms.max(video_end);
    {
        let st = vm.native_state_mut::<LayerState>(this)?;
        st.width = dst_w;
        st.height = dst_h;
        st.image_left = 0;
        st.image_top = 0;
        st.image_width = dst_w;
        st.image_height = dst_h;
        st.pixels = vec![0u8; (dst_w * dst_h * 4) as usize];
        st.layer_type = if alpha { LT_ALPHA } else { LT_OPAQUE };
        st.touch_image();
        st.movie = Some(LayerMovieState {
            player: Arc::new(Mutex::new(player)),
            storage: name,
            loop_play: false,
            alpha,
            playing: false,
            width: fw.max(1) as u32,
            height: fh.max(1) as u32,
            video_end_ms: video_end,
            total_time_ms: total_time,
            start_ms: 0,
            audio_voice: None,
        });
    }
    mark_render(vm);
    Ok(Value::Void)
}

pub fn layer_movie_start(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let loop_play = arg_bool(args, 0);
    let now = movie_now(vm);
    let present = {
        let st = vm.native_state_mut::<LayerState>(this)?;
        match st.movie.as_mut() {
            Some(m) => {
                m.loop_play = loop_play;
                m.playing = true;
                m.start_ms = now;
                true
            }
            None => false,
        }
    };
    if !present {
        return Ok(Value::Void);
    }
    start_movie_audio(vm, this, 0)?;
    call_movie_callback(vm, this, "onStartMovie")?;
    Ok(Value::Void)
}

/// Stop the layer movie. `fire_callback` mirrors the reference
/// `layerExMovie::stopMovie` which invokes `onStopMovie` only when the movie
/// was actually playing.
pub fn layer_movie_stop_impl(
    vm: &mut Vm,
    this: ObjId,
    fire_callback: bool,
) -> Result<(), TjsThrow> {
    let was_playing = vm
        .native_state::<LayerState>(this)
        .ok()
        .and_then(|st| st.movie.as_ref().map(|m| m.playing))
        .unwrap_or(false);
    stop_movie_audio(vm, this);
    if let Ok(mut st) = vm.native_state_mut::<LayerState>(this) {
        st.movie = None;
    }
    mark_render(vm);
    if fire_callback && was_playing {
        call_movie_callback(vm, this, "onStopMovie")?;
    }
    Ok(())
}

pub fn layer_movie_stop(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    layer_movie_stop_impl(vm, this, true)?;
    Ok(Value::Void)
}

pub fn layer_movie_is_playing(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let playing = vm
        .native_state::<LayerState>(this)?
        .movie
        .as_ref()
        .map(|m| m.playing)
        .unwrap_or(false);
    Ok(Value::bool(playing))
}

/// Per-frame pump equivalent of `layerExMovie::OnContinuousCallback`.
pub fn poll_layer_movies(vm: &mut Vm, now: i64) -> Result<(), TjsThrow> {
    let ids: Vec<ObjId> = match host_handle(vm) {
        Some(h) => {
            let mut hb = h.borrow_mut();
            let ids = hb.layers.clone();
            hb.layers.retain(|id| vm.arena.get(*id).is_some());
            ids
        }
        None => return Ok(()),
    };
    for id in ids {
        if vm.arena.get(id).is_none() {
            continue;
        }
        let snap = match vm.native_state::<LayerState>(id) {
            Ok(st) => match &st.movie {
                Some(m) if m.playing => Some((
                    m.player.clone(),
                    m.loop_play,
                    m.alpha,
                    m.video_end_ms,
                    m.total_time_ms,
                    m.start_ms,
                )),
                _ => None,
            },
            Err(_) => continue,
        };
        let Some((player, loop_play, alpha, end_ms, total_ms, start_ms)) = snap else {
            continue;
        };
        let mut pos = (now - start_ms).max(0);
        let end = if end_ms > 0 { end_ms } else { total_ms };
        let mut restarted = false;
        if end > 0 && pos >= end {
            if loop_play {
                {
                    let mut p = player.lock().unwrap();
                    p.reset();
                }
                stop_movie_audio(vm, id);
                {
                    let st = vm.native_state_mut::<LayerState>(id)?;
                    if let Some(m) = st.movie.as_mut() {
                        m.start_ms = now;
                    }
                }
                start_movie_audio(vm, id, 0)?;
                pos = 0;
                restarted = true;
            } else {
                layer_movie_stop_impl(vm, id, true)?;
                continue;
            }
        }
        if restarted {
            // also reset last presented frame so frame 0 is delivered again
            let mut p = player.lock().unwrap();
            p.last_presented_pts = None;
        }
        let presented = {
            let mut p = player.lock().unwrap();
            p.present_at(pos)
        };
        if let Some((_pts, frame)) = presented {
            apply_movie_frame(vm, id, alpha, frame);
            call_movie_callback(vm, id, "onUpdateMovie")?;
        }
    }
    Ok(())
}
