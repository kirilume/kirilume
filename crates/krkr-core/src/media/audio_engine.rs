//! Software audio mixer backed by cpal's default output stream.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]
//!
//! WaveSoundBuffer / CDDASoundBuffer / etc. register voices here; the output
//! callback mixes all active voices into the device sample format with linear
//! resampling, looping and panning. When no audio device is available the
//! engine degrades gracefully: voices are still advanced by wall-clock time by
//! `poll_audio` so status changes, fades and labels remain correct.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Shared sample storage: normal buffers keep f32 (movie/video) while
/// WaveSoundBuffer stores compact i16 samples to halve long BGM memory.
#[derive(Clone)]
pub enum PcmData {
    F32(Arc<Vec<f32>>),
    I16(Arc<Vec<i16>>),
}

impl PcmData {
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            PcmData::F32(v) => v.len(),
            PcmData::I16(v) => v.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn sample(&self, i: usize) -> f32 {
        match self {
            PcmData::F32(v) => v.get(i).copied().unwrap_or(0.0),
            PcmData::I16(v) => v.get(i).copied().map(|x| x as f32 / 32768.0).unwrap_or(0.0),
        }
    }
}

#[derive(Clone)]
pub struct Voice {
    pub pcm: PcmData,
    pub channels: usize,
    pub sample_rate: u32,
    /// Playback position in source frames (fractional).
    pub pos: f64,
    pub playing: bool,
    pub paused: bool,
    pub looping: bool,
    pub loop_start: f64,
    pub loop_end: f64,
    /// Linear volume multiplier (0.0..=1.0+).
    pub volume: f32,
    /// Pan in -1.0..=1.0.
    pub pan: f32,
    /// Playback rate multiplier (frequency / sample_rate).
    pub rate: f32,
    pub finished: bool,
}

impl Voice {
    fn total_frames(&self) -> f64 {
        if self.channels == 0 {
            0.0
        } else {
            (self.pcm.len() / self.channels) as f64
        }
    }

    #[inline]
    fn sample(&self, frame: f64, ch: usize) -> f32 {
        let total = self.total_frames();
        if total <= 0.0 {
            return 0.0;
        }
        let f = frame.floor() as i64;
        let frac = (frame - f as f64) as f32;
        let ch_n = self.channels;
        let idx = |fi: i64| -> f32 {
            let fi = if fi < 0 {
                0
            } else if fi as f64 >= total {
                (total as i64 - 1).max(0)
            } else {
                fi
            };
            let c = if ch_n == 1 { 0 } else { ch.min(ch_n - 1) };
            self.pcm.sample(fi as usize * ch_n + c)
        };
        let a = idx(f);
        let b = idx(f + 1);
        a + (b - a) * frac
    }

    /// Advance by `frames` output frames at `out_rate`; returns true if the
    /// voice hit its end (non-looping) during this advance.
    fn advance(&mut self, frames: usize, out_rate: f64) -> bool {
        if !self.playing || self.paused {
            return false;
        }
        let total = self.total_frames();
        if total <= 0.0 {
            self.finished = true;
            self.playing = false;
            return true;
        }
        let step = self.rate as f64 * self.sample_rate as f64 / out_rate;
        let end = if self.looping && self.loop_end > self.loop_start + 0.5 {
            self.loop_end.min(total)
        } else if self.looping {
            total
        } else {
            total
        };
        let start = if self.looping && self.loop_end > self.loop_start + 0.5 {
            self.loop_start.clamp(0.0, total)
        } else {
            0.0
        };
        self.pos += step * frames as f64;
        if self.pos >= end {
            if self.looping {
                let len = (end - start).max(1.0);
                self.pos = start + (self.pos - end) % len;
                false
            } else {
                self.pos = total;
                self.finished = true;
                self.playing = false;
                true
            }
        } else {
            false
        }
    }
}

#[derive(Default)]
pub struct MixState {
    pub voices: HashMap<u64, Voice>,
    pub next_id: u64,
    pub global_volume: f32,
}

pub struct AudioEngine {
    state: Arc<Mutex<MixState>>,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Option<cpal::Stream>,
    pub active: bool,
    pub device_rate: u32,
    pub device_channels: usize,
}

impl AudioEngine {
    pub fn new() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            // No WebAudio output yet: voices still advance via poll_audio.
            Self::new_silent()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let state = Arc::new(Mutex::new(MixState {
                voices: HashMap::new(),
                next_id: 1,
                global_volume: 1.0,
            }));
            let mut engine = AudioEngine {
                state: state.clone(),
                _stream: None,
                active: false,
                device_rate: 44100,
                device_channels: 2,
            };
            if let Some((stream, rate, channels)) = build_output(state) {
                engine._stream = Some(stream);
                engine.active = true;
                engine.device_rate = rate;
                engine.device_channels = channels;
            }
            engine
        }
    }

    /// Silent/offscreen mode: no output stream is opened; voice positions and
    /// status transitions are still advanced by `poll_audio`/`advance_silent`.
    pub fn new_silent() -> Self {
        let state = Arc::new(Mutex::new(MixState {
            voices: HashMap::new(),
            next_id: 1,
            global_volume: 1.0,
        }));
        AudioEngine {
            state,
            #[cfg(not(target_arch = "wasm32"))]
            _stream: None,
            active: false,
            device_rate: 44100,
            device_channels: 2,
        }
    }

    pub fn add_voice(&mut self, voice: Voice) -> u64 {
        let mut st = self.state.lock().unwrap();
        let id = st.next_id;
        st.next_id += 1;
        st.voices.insert(id, voice);
        id
    }

    pub fn remove_voice(&mut self, id: u64) {
        let mut st = self.state.lock().unwrap();
        st.voices.remove(&id);
    }

    pub fn voice_count(&self) -> usize {
        self.state.lock().unwrap().voices.len()
    }

    pub fn with_voice<R>(&self, id: u64, f: impl FnOnce(&mut Voice) -> R) -> Option<R> {
        let mut st = self.state.lock().unwrap();
        st.voices.get_mut(&id).map(f)
    }

    pub fn voice_status(&self, id: u64) -> Option<(f64, bool)> {
        let st = self.state.lock().unwrap();
        st.voices.get(&id).map(|v| (v.pos, v.finished))
    }

    pub fn set_global_volume(&self, v: f32) {
        let mut st = self.state.lock().unwrap();
        st.global_volume = v;
    }

    /// Advance all voices when there is no audio device (wall clock fallback).
    pub fn advance_silent(&mut self, secs: f64) {
        if self.active {
            return;
        }
        let mut st = self.state.lock().unwrap();
        let frames = (secs.max(0.0) * 44100.0) as usize;
        for v in st.voices.values_mut() {
            v.advance(frames, 44100.0);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_output(
    state: Arc<Mutex<MixState>>,
) -> Option<(cpal::Stream, u32, usize)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::SampleFormat;
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let err_fn = |err| eprintln!("[audio] stream error: {}", err);
    let stream = match format {
        SampleFormat::F32 => {
            let st = state.clone();
            let ch = channels;
            device
                .build_output_stream(
                    config.clone(),
                    move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                        mix_block(&st, data, ch, rate as f64);
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        SampleFormat::I16 => {
            let st = state.clone();
            let ch = channels;
            device
                .build_output_stream(
                    config.clone(),
                    move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        let mut tmp = vec![0f32; data.len()];
                        mix_block(&st, &mut tmp, ch, rate as f64);
                        for (o, v) in data.iter_mut().zip(tmp.iter()) {
                            *o = (*v * 32767.0).clamp(-32768.0, 32767.0) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        SampleFormat::U16 => {
            let st = state.clone();
            let ch = channels;
            device
                .build_output_stream(
                    config.clone(),
                    move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                        let mut tmp = vec![0f32; data.len()];
                        mix_block(&st, &mut tmp, ch, rate as f64);
                        for (o, v) in data.iter_mut().zip(tmp.iter()) {
                            *o = ((*v * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16;
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        SampleFormat::I32 => {
            let st = state.clone();
            let ch = channels;
            device
                .build_output_stream(
                    config.clone(),
                    move |data: &mut [i32], _: &cpal::OutputCallbackInfo| {
                        let mut tmp = vec![0f32; data.len()];
                        mix_block(&st, &mut tmp, ch, rate as f64);
                        for (o, v) in data.iter_mut().zip(tmp.iter()) {
                            *o = (*v * 2147483647.0).clamp(-2147483648.0, 2147483647.0) as i32;
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        _ => return None,
    };
    stream.play().ok()?;
    Some((stream, rate, channels))
}

fn mix_block(state: &Arc<Mutex<MixState>>, out: &mut [f32], channels: usize, rate: f64) {
    for s in out.iter_mut() {
        *s = 0.0;
    }
    let mut st = match state.lock() {
        Ok(s) => s,
        Err(_) => return,
    };
    let frames = if channels > 0 { out.len() / channels } else { 0 };
    if frames == 0 {
        return;
    }
    let master = st.global_volume;
    let mut finished = Vec::new();
    for (id, v) in st.voices.iter_mut() {
        if !v.playing || v.paused {
            continue;
        }
        let vol = v.volume * master;
        let pan = v.pan.clamp(-1.0, 1.0);
        let l_gain = if pan <= 0.0 { 1.0 } else { 1.0 - pan };
        let r_gain = if pan >= 0.0 { 1.0 } else { 1.0 + pan };
        let start_pos = v.pos;
        let step = v.rate as f64 * v.sample_rate as f64 / rate;
        let total = v.total_frames();
        if total <= 0.0 {
            finished.push(*id);
            v.finished = true;
            v.playing = false;
            continue;
        }
        let looping = v.looping;
        let loop_end = if looping && v.loop_end > v.loop_start + 0.5 {
            v.loop_end.min(total)
        } else {
            total
        };
        let loop_start = if looping && v.loop_end > v.loop_start + 0.5 {
            v.loop_start.clamp(0.0, total)
        } else {
            0.0
        };
        let mut pos = start_pos;
        for f in 0..frames {
            if pos >= loop_end {
                if looping {
                    let len = (loop_end - loop_start).max(1.0);
                    pos = loop_start + (pos - loop_end) % len;
                } else {
                    finished.push(*id);
                    v.finished = true;
                    v.playing = false;
                    break;
                }
            }
            let src_ch = v.channels.max(1);
            let (mut sl, mut sr);
            if src_ch == 1 {
                let s = v.sample(pos, 0);
                sl = s;
                sr = s;
            } else {
                sl = v.sample(pos, 0);
                sr = v.sample(pos, 1);
            }
            sl *= vol * l_gain;
            sr *= vol * r_gain;
            let base = f * channels;
            if channels == 1 {
                out[base] += (sl + sr) * 0.5;
            } else {
                out[base] += sl;
                out[base + 1] += sr;
                for c in 2..channels {
                    out[base + c] += 0.0;
                }
            }
            pos += step;
        }
        v.pos = pos;
    }
    for id in finished {
        st.voices.remove(&id);
    }
    for s in out.iter_mut() {
        *s = s.clamp(-1.0, 1.0);
    }
}
