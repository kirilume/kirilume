//! Optional FFmpeg movie backend.
//!
//! `ffmpeg.dll` (FFmpeg 6.x) is loaded dynamically at runtime from
//! `KRKR_FFMPEG_DLL`, next to the executable, or from the DLL search path.
//! When it is missing or has a different ABI version the backend simply stays
//! unregistered and the built-in Rust backend keeps working.
//!
//! Struct offsets below were generated for FFmpeg 6.1 (libavformat 60,
//! libavcodec 60, libavutil 58, libswscale 7, libswresample 4) and are guarded
//! by the version check in `FFmpegMovieBackend::load`.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use libloading::Library;

use crate::media::movie::{
    AudioFrame, MovieBackend, MovieDecoder, MovieDemuxer, MovieFrame, MoviePacket, MovieStream,
    StreamKind, VideoFrame,
};

// ---- FFmpeg 6.1 struct offsets (x86_64) ----------------------------------
const OFF_FMT_NB_STREAMS: usize = 44;
const OFF_FMT_STREAMS: usize = 48;
const OFF_FMT_START_TIME: usize = 64;
const OFF_FMT_DURATION: usize = 72;

const OFF_STREAM_INDEX: usize = 8;
const OFF_STREAM_CODECPAR: usize = 16;
const OFF_STREAM_TIME_BASE: usize = 32;
const OFF_STREAM_DURATION: usize = 48;
const OFF_STREAM_DISPOSITION: usize = 64;
const OFF_STREAM_SAMPLE_ASPECT: usize = 72;
const OFF_STREAM_AVG_FRAME_RATE: usize = 88;
const OFF_STREAM_R_FRAME_RATE: usize = 216;

const OFF_PAR_CODEC_TYPE: usize = 0;
const OFF_PAR_CODEC_ID: usize = 4;
const OFF_PAR_CODEC_TAG: usize = 8;
const OFF_PAR_EXTRADATA: usize = 16;
const OFF_PAR_EXTRADATA_SIZE: usize = 24;
const OFF_PAR_FORMAT: usize = 28;
const OFF_PAR_BIT_RATE: usize = 32;
const OFF_PAR_WIDTH: usize = 56;
const OFF_PAR_HEIGHT: usize = 60;
const OFF_PAR_SAMPLE_ASPECT: usize = 64;
const OFF_PAR_SAMPLE_RATE: usize = 116;
const OFF_PAR_BLOCK_ALIGN: usize = 120;
const OFF_PAR_CH_LAYOUT: usize = 144;
const OFF_PAR_FRAMERATE: usize = 168;

const OFF_PKT_PTS: usize = 8;
const OFF_PKT_DTS: usize = 16;
const OFF_PKT_DATA: usize = 24;
const OFF_PKT_SIZE: usize = 32;
const OFF_PKT_STREAM_INDEX: usize = 36;
const OFF_PKT_FLAGS: usize = 40;
const OFF_PKT_DURATION: usize = 64;

const OFF_FRAME_LINESIZE: usize = 64;
const OFF_FRAME_EXTENDED_DATA: usize = 96;
const OFF_FRAME_WIDTH: usize = 104;
const OFF_FRAME_HEIGHT: usize = 108;
const OFF_FRAME_NB_SAMPLES: usize = 112;
const OFF_FRAME_FORMAT: usize = 116;
const OFF_FRAME_PTS: usize = 136;
const OFF_FRAME_SAMPLE_RATE: usize = 208;
const OFF_FRAME_BEST_EFFORT_TS: usize = 344;
const OFF_FRAME_CH_LAYOUT: usize = 448;

const AV_NOPTS_VALUE: i64 = i64::MIN;
const AVERROR_EAGAIN: i32 = -11;
const AVSEEK_FLAG_BACKWARD: i32 = 1;
const AV_PIX_FMT_RGBA: i32 = 26;
const AV_SAMPLE_FMT_FLT: i32 = 3;
const SWS_BILINEAR: i32 = 2;

#[inline]
unsafe fn rd_i32(p: *const u8, off: usize) -> i32 {
    (p.add(off) as *const i32).read_unaligned()
}
#[inline]
unsafe fn rd_u32(p: *const u8, off: usize) -> u32 {
    (p.add(off) as *const u32).read_unaligned()
}
#[inline]
unsafe fn rd_i64(p: *const u8, off: usize) -> i64 {
    (p.add(off) as *const i64).read_unaligned()
}
#[inline]
unsafe fn rd_ptr(p: *const u8, off: usize) -> *mut u8 {
    (p.add(off) as *const *mut u8).read_unaligned()
}
#[inline]
unsafe fn wr_i32(p: *mut u8, off: usize, v: i32) {
    (p.add(off) as *mut i32).write_unaligned(v);
}
#[inline]
unsafe fn wr_u32(p: *mut u8, off: usize, v: u32) {
    (p.add(off) as *mut u32).write_unaligned(v);
}
#[inline]
unsafe fn wr_i64(p: *mut u8, off: usize, v: i64) {
    (p.add(off) as *mut i64).write_unaligned(v);
}
#[inline]
unsafe fn wr_ptr(p: *mut u8, off: usize, v: *mut u8) {
    (p.add(off) as *mut *mut u8).write_unaligned(v);
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AvRational {
    num: i32,
    den: i32,
}

#[repr(C)]
struct AvChannelLayout {
    order: i32,
    nb_channels: i32,
    u: u64,
    opaque: *mut c_void,
}

impl Default for AvChannelLayout {
    fn default() -> Self {
        AvChannelLayout {
            order: 0,
            nb_channels: 0,
            u: 0,
            opaque: ptr::null_mut(),
        }
    }
}

#[allow(non_snake_case)]
struct FfmpegApi {
    _lib: Library,
    avformat_open_input: unsafe extern "C" fn(*mut *mut u8, *const c_char, *const c_void, *mut *mut c_void) -> i32,
    avformat_find_stream_info: unsafe extern "C" fn(*mut u8, *mut *mut c_void) -> i32,
    avformat_close_input: unsafe extern "C" fn(*mut *mut u8),
    av_read_frame: unsafe extern "C" fn(*mut u8, *mut u8) -> i32,
    av_seek_frame: unsafe extern "C" fn(*mut u8, i32, i64, i32) -> i32,
    avcodec_get_name: unsafe extern "C" fn(i32) -> *const c_char,
    avcodec_find_decoder: unsafe extern "C" fn(i32) -> *const u8,
    avcodec_find_decoder_by_name: unsafe extern "C" fn(*const c_char) -> *const u8,
    avcodec_alloc_context3: unsafe extern "C" fn(*const u8) -> *mut u8,
    avcodec_free_context: unsafe extern "C" fn(*mut *mut u8),
    avcodec_parameters_to_context: unsafe extern "C" fn(*mut u8, *const u8) -> i32,
    avcodec_parameters_alloc: unsafe extern "C" fn() -> *mut u8,
    avcodec_parameters_free: unsafe extern "C" fn(*mut *mut u8),
    avcodec_open2: unsafe extern "C" fn(*mut u8, *const u8, *mut *mut c_void) -> i32,
    avcodec_send_packet: unsafe extern "C" fn(*mut u8, *const u8) -> i32,
    avcodec_receive_frame: unsafe extern "C" fn(*mut u8, *mut u8) -> i32,
    avcodec_flush_buffers: unsafe extern "C" fn(*mut u8),
    av_packet_alloc: unsafe extern "C" fn() -> *mut u8,
    av_packet_free: unsafe extern "C" fn(*mut *mut u8),
    av_packet_unref: unsafe extern "C" fn(*mut u8),
    av_new_packet: unsafe extern "C" fn(*mut u8, i32) -> i32,
    av_frame_alloc: unsafe extern "C" fn() -> *mut u8,
    av_frame_free: unsafe extern "C" fn(*mut *mut u8),
    av_frame_unref: unsafe extern "C" fn(*mut u8),
    av_mallocz: unsafe extern "C" fn(usize) -> *mut c_void,
    sws_getContext: unsafe extern "C" fn(
        i32, i32, i32, i32, i32, i32, i32, *const c_void, *const c_void, *const f64,
    ) -> *mut u8,
    sws_scale: unsafe extern "C" fn(
        *mut u8,
        *const *const u8,
        *const i32,
        i32,
        i32,
        *mut *mut u8,
        *const i32,
    ) -> i32,
    sws_freeContext: unsafe extern "C" fn(*mut u8),
    swr_alloc_set_opts2: unsafe extern "C" fn(
        *mut *mut u8,
        *const AvChannelLayout,
        i32,
        i32,
        *const AvChannelLayout,
        i32,
        i32,
        i32,
        *mut c_void,
    ) -> i32,
    swr_init: unsafe extern "C" fn(*mut u8) -> i32,
    swr_free: unsafe extern "C" fn(*mut *mut u8),
    swr_get_out_samples: unsafe extern "C" fn(*mut u8, i32) -> i32,
    swr_convert: unsafe extern "C" fn(*mut u8, *mut *mut u8, i32, *const *const u8, i32) -> i32,
    av_channel_layout_default: unsafe extern "C" fn(*mut AvChannelLayout, i32),
    av_channel_layout_uninit: unsafe extern "C" fn(*mut AvChannelLayout),
    av_guess_frame_rate: unsafe extern "C" fn(*mut u8, *mut u8, *mut c_void) -> AvRational,
    avutil_version: unsafe extern "C" fn() -> u32,
    avcodec_version: unsafe extern "C" fn() -> u32,
    avformat_version: unsafe extern "C" fn() -> u32,
    swscale_version: unsafe extern "C" fn() -> u32,
    swresample_version: unsafe extern "C" fn() -> u32,
}

unsafe impl Send for FfmpegApi {}
unsafe impl Sync for FfmpegApi {}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &str) -> Option<T> {
    let sym = lib.get::<T>(name.as_bytes()).ok()?;
    Some(*sym)
}

#[cfg(target_os = "windows")]
const FFMPEG_LIB_NAMES: &[&str] = &["ffmpeg.dll"];
#[cfg(target_os = "android")]
const FFMPEG_LIB_NAMES: &[&str] = &["libffmpeg.so"];
#[cfg(target_os = "macos")]
const FFMPEG_LIB_NAMES: &[&str] = &["libffmpeg.dylib", "libffmpeg.so"];
#[cfg(all(unix, not(target_os = "android"), not(target_os = "macos")))]
const FFMPEG_LIB_NAMES: &[&str] = &["libffmpeg.so"];
#[cfg(not(any(target_os = "windows", unix)))]
const FFMPEG_LIB_NAMES: &[&str] = &["ffmpeg.dll", "libffmpeg.so"];

impl FfmpegApi {
    fn load() -> Option<Arc<Self>> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("KRKR_FFMPEG_DLL") {
            if !p.is_empty() {
                candidates.push(PathBuf::from(p));
            }
        }
        if let Ok(p) = std::env::var("KRKR_FFMPEG_LIB") {
            if !p.is_empty() {
                candidates.push(PathBuf::from(p));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for name in FFMPEG_LIB_NAMES {
                    candidates.push(dir.join(name));
                }
            }
        }
        for name in FFMPEG_LIB_NAMES {
            candidates.push(PathBuf::from(name));
        }
        let lib = candidates.iter().find_map(|p| {
            // SAFETY: loading a shared library is inherently unsafe; the
            // library is validated by the version check below.
            unsafe { Library::new(p).ok() }
        })?;
        let api = unsafe {
            FfmpegApi {
                avformat_open_input: load_sym(&lib, "avformat_open_input")?,
                avformat_find_stream_info: load_sym(&lib, "avformat_find_stream_info")?,
                avformat_close_input: load_sym(&lib, "avformat_close_input")?,
                av_read_frame: load_sym(&lib, "av_read_frame")?,
                av_seek_frame: load_sym(&lib, "av_seek_frame")?,
                avcodec_get_name: load_sym(&lib, "avcodec_get_name")?,
                avcodec_find_decoder: load_sym(&lib, "avcodec_find_decoder")?,
                avcodec_find_decoder_by_name: load_sym(&lib, "avcodec_find_decoder_by_name")?,
                avcodec_alloc_context3: load_sym(&lib, "avcodec_alloc_context3")?,
                avcodec_free_context: load_sym(&lib, "avcodec_free_context")?,
                avcodec_parameters_to_context: load_sym(&lib, "avcodec_parameters_to_context")?,
                avcodec_parameters_alloc: load_sym(&lib, "avcodec_parameters_alloc")?,
                avcodec_parameters_free: load_sym(&lib, "avcodec_parameters_free")?,
                avcodec_open2: load_sym(&lib, "avcodec_open2")?,
                avcodec_send_packet: load_sym(&lib, "avcodec_send_packet")?,
                avcodec_receive_frame: load_sym(&lib, "avcodec_receive_frame")?,
                avcodec_flush_buffers: load_sym(&lib, "avcodec_flush_buffers")?,
                av_packet_alloc: load_sym(&lib, "av_packet_alloc")?,
                av_packet_free: load_sym(&lib, "av_packet_free")?,
                av_packet_unref: load_sym(&lib, "av_packet_unref")?,
                av_new_packet: load_sym(&lib, "av_new_packet")?,
                av_frame_alloc: load_sym(&lib, "av_frame_alloc")?,
                av_frame_free: load_sym(&lib, "av_frame_free")?,
                av_frame_unref: load_sym(&lib, "av_frame_unref")?,
                av_mallocz: load_sym(&lib, "av_mallocz")?,
                sws_getContext: load_sym(&lib, "sws_getContext")?,
                sws_scale: load_sym(&lib, "sws_scale")?,
                sws_freeContext: load_sym(&lib, "sws_freeContext")?,
                swr_alloc_set_opts2: load_sym(&lib, "swr_alloc_set_opts2")?,
                swr_init: load_sym(&lib, "swr_init")?,
                swr_free: load_sym(&lib, "swr_free")?,
                swr_get_out_samples: load_sym(&lib, "swr_get_out_samples")?,
                swr_convert: load_sym(&lib, "swr_convert")?,
                av_channel_layout_default: load_sym(&lib, "av_channel_layout_default")?,
                av_channel_layout_uninit: load_sym(&lib, "av_channel_layout_uninit")?,
                av_guess_frame_rate: load_sym(&lib, "av_guess_frame_rate")?,
                avutil_version: load_sym(&lib, "avutil_version")?,
                avcodec_version: load_sym(&lib, "avcodec_version")?,
                avformat_version: load_sym(&lib, "avformat_version")?,
                swscale_version: load_sym(&lib, "swscale_version")?,
                swresample_version: load_sym(&lib, "swresample_version")?,
                _lib: lib,
            }
        };
        if unsafe {
            (api.avcodec_version)() >> 16 != 60
                || (api.avformat_version)() >> 16 != 60
                || (api.avutil_version)() >> 16 != 58
                || (api.swscale_version)() >> 16 != 7
                || (api.swresample_version)() >> 16 != 4
        } {
            return None;
        }
        Some(Arc::new(api))
    }
}

fn codec_id_from_name(name: &str) -> i32 {
    match name.to_ascii_lowercase().as_str() {
        "h264" => 27,
        "hevc" => 173,
        "mpeg1video" => 1,
        "mpeg2video" => 2,
        "mpeg4" => 12,
        "vp8" => 139,
        "vp9" => 167,
        "theora" => 30,
        "mjpeg" => 7,
        "wmv3" => 71,
        "vc1" => 70,
        "aac" => 86018,
        "mp3" => 86017,
        "vorbis" => 86021,
        "opus" => 86076,
        "flac" => 86028,
        "ac3" => 86019,
        "wmav2" => 86024,
        "wmapro" => 86053,
        "pcm_s16le" => 65536,
        _ => 0,
    }
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn hint_extension(hint: &str) -> String {
    hint.rsplit('.')
        .next()
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("bin")
        .to_string()
}

/// Writable directories for temporary movie staging files. Android app
/// processes cannot write `/tmp`; fall back to the app cache directory derived
/// from `/proc/self/cmdline` when needed.
fn movie_temp_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(p) = std::env::var("KRKR_TEMP_DIR") {
        if !p.is_empty() {
            dirs.push(PathBuf::from(p));
        }
    }
    dirs.push(std::env::temp_dir());
    #[cfg(target_os = "android")]
    {
        if let Ok(cmdline) = std::fs::read("/proc/self/cmdline") {
            let raw = cmdline.split(|b| *b == 0).next().unwrap_or(&[]);
            let full = String::from_utf8_lossy(raw);
            let pkg = full.split(':').next().unwrap_or("");
            if !pkg.is_empty() {
                dirs.push(PathBuf::from(format!("/data/user/0/{}/cache", pkg)));
                dirs.push(PathBuf::from(format!("/data/data/{}/cache", pkg)));
            }
        }
    }
    dirs
}

struct FfmpegDemuxer {
    api: Arc<FfmpegApi>,
    fmt: *mut u8,
    pkt: *mut u8,
    temp_path: Option<PathBuf>,
    streams: Vec<MovieStream>,
    stream_timebases: Vec<(i32, i32)>,
    stream_fps: Vec<f64>,
    duration_ms: f64,
    start_time_ms: f64,
}

unsafe impl Send for FfmpegDemuxer {}

impl FfmpegDemuxer {
    fn new(api: Arc<FfmpegApi>) -> Self {
        FfmpegDemuxer {
            api,
            fmt: ptr::null_mut(),
            pkt: ptr::null_mut(),
            temp_path: None,
            streams: Vec::new(),
            stream_timebases: Vec::new(),
            stream_fps: Vec::new(),
            duration_ms: 0.0,
            start_time_ms: 0.0,
        }
    }

    unsafe fn cleanup(&mut self) {
        let api = &self.api;
        if !self.pkt.is_null() {
            (api.av_packet_free)(&mut self.pkt);
            self.pkt = ptr::null_mut();
        }
        if !self.fmt.is_null() {
            (api.avformat_close_input)(&mut self.fmt);
            self.fmt = ptr::null_mut();
        }
        if let Some(p) = self.temp_path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for FfmpegDemuxer {
    fn drop(&mut self) {
        unsafe { self.cleanup() };
    }
}

impl MovieDemuxer for FfmpegDemuxer {
    fn name(&self) -> &'static str {
        "ffmpeg"
    }

    fn open(&mut self, data: Arc<Vec<u8>>, hint: &str) -> bool {
        unsafe {
            self.cleanup();
            let api = self.api.clone();
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let ext = hint_extension(hint);
            let mut staged = None;
            for dir in movie_temp_dirs() {
                let _ = std::fs::create_dir_all(&dir);
                let candidate = dir.join(format!(
                    "krkr_movie_{}_{}.{}",
                    std::process::id(),
                    seq,
                    ext
                ));
                if std::fs::write(&candidate, data.as_slice()).is_ok() {
                    staged = Some(candidate);
                    break;
                }
            }
            let Some(path) = staged else {
                return false;
            };
            let Ok(cpath) = CString::new(path.to_string_lossy().as_bytes()) else {
                let _ = std::fs::remove_file(&path);
                return false;
            };
            let mut fmt: *mut u8 = ptr::null_mut();
            let rc = (api.avformat_open_input)(&mut fmt, cpath.as_ptr(), ptr::null(), ptr::null_mut());
            if rc < 0 || fmt.is_null() {
                let _ = std::fs::remove_file(&path);
                return false;
            }
            if (api.avformat_find_stream_info)(fmt, ptr::null_mut()) < 0 {
                (api.avformat_close_input)(&mut fmt);
                let _ = std::fs::remove_file(&path);
                return false;
            }
            self.temp_path = Some(path);
            self.fmt = fmt;

            let start = rd_i64(fmt, OFF_FMT_START_TIME);
            self.start_time_ms = if start != AV_NOPTS_VALUE && start > 0 {
                start as f64 / 1000.0
            } else {
                0.0
            };
            let dur = rd_i64(fmt, OFF_FMT_DURATION);
            let mut duration_ms = if dur != AV_NOPTS_VALUE && dur > 0 {
                dur as f64 / 1000.0
            } else {
                0.0
            };

            let nb = rd_u32(fmt, OFF_FMT_NB_STREAMS) as usize;
            let streams_ptr = rd_ptr(fmt, OFF_FMT_STREAMS) as *const *mut u8;
            self.stream_timebases = vec![(0, 0); nb];
            self.stream_fps = vec![0.0; nb];
            let mut streams = Vec::new();
            if !streams_ptr.is_null() {
                for i in 0..nb {
                    let st = *streams_ptr.add(i);
                    if st.is_null() {
                        continue;
                    }
                    let par = rd_ptr(st, OFF_STREAM_CODECPAR) as *const u8;
                    if par.is_null() {
                        continue;
                    }
                    let codec_type = rd_i32(par, OFF_PAR_CODEC_TYPE);
                    let kind = match codec_type {
                        0 => StreamKind::Video,
                        1 => StreamKind::Audio,
                        _ => continue,
                    };
                    let idx = rd_i32(st, OFF_STREAM_INDEX);
                    let codec_id = rd_i32(par, OFF_PAR_CODEC_ID);
                    let name_ptr = (api.avcodec_get_name)(codec_id);
                    let codec = if name_ptr.is_null() {
                        "unknown".to_string()
                    } else {
                        CStr::from_ptr(name_ptr)
                            .to_string_lossy()
                            .to_ascii_lowercase()
                    };
                    let mut tb = AvRational {
                        num: rd_i32(st, OFF_STREAM_TIME_BASE),
                        den: rd_i32(st, OFF_STREAM_TIME_BASE + 4),
                    };
                    let _ = &mut tb;
                    let mut fps = AvRational {
                        num: rd_i32(st, OFF_STREAM_AVG_FRAME_RATE),
                        den: rd_i32(st, OFF_STREAM_AVG_FRAME_RATE + 4),
                    };
                    if fps.num <= 0 || fps.den <= 0 {
                        fps = AvRational {
                            num: rd_i32(st, OFF_STREAM_R_FRAME_RATE),
                            den: rd_i32(st, OFF_STREAM_R_FRAME_RATE + 4),
                        };
                    }
                    if kind == StreamKind::Video && (fps.num <= 0 || fps.den <= 0) {
                        let guessed = (api.av_guess_frame_rate)(fmt, st, ptr::null_mut());
                        if guessed.num > 0 && guessed.den > 0 {
                            fps = guessed;
                        }
                    }
                    if (idx as usize) < nb {
                        self.stream_timebases[idx as usize] = (tb.num, tb.den);
                        self.stream_fps[idx as usize] = if fps.den > 0 {
                            fps.num as f64 / fps.den as f64
                        } else {
                            0.0
                        };
                    }
                    let stream_dur = rd_i64(st, OFF_STREAM_DURATION);
                    let stream_dur_ms = if stream_dur >= 0 && tb.den > 0 && tb.num > 0 {
                        stream_dur as f64 * tb.num as f64 / tb.den as f64 * 1000.0
                    } else {
                        0.0
                    };
                    if stream_dur_ms > duration_ms {
                        duration_ms = stream_dur_ms;
                    }
                    let ed_ptr = rd_ptr(par, OFF_PAR_EXTRADATA);
                    let ed_size = rd_i32(par, OFF_PAR_EXTRADATA_SIZE).max(0) as usize;
                    let extradata = if !ed_ptr.is_null() && ed_size > 0 {
                        slice::from_raw_parts(ed_ptr, ed_size).to_vec()
                    } else {
                        Vec::new()
                    };
                    let sar = AvRational {
                        num: rd_i32(st, OFF_STREAM_SAMPLE_ASPECT),
                        den: rd_i32(st, OFF_STREAM_SAMPLE_ASPECT + 4),
                    };
                    streams.push(MovieStream {
                        kind,
                        id: idx,
                        codec,
                        native_codec: codec_id as u32,
                        codec_tag: rd_u32(par, OFF_PAR_CODEC_TAG),
                        time_base_num: tb.num,
                        time_base_den: tb.den,
                        duration_ms: stream_dur_ms,
                        width: rd_i32(par, OFF_PAR_WIDTH),
                        height: rd_i32(par, OFF_PAR_HEIGHT),
                        fps_num: fps.num,
                        fps_den: fps.den,
                        sample_aspect_num: if sar.num > 0 { sar.num } else { 1 },
                        sample_aspect_den: if sar.den > 0 { sar.den } else { 1 },
                        sample_rate: rd_i32(par, OFF_PAR_SAMPLE_RATE),
                        channels: rd_i32(par, OFF_PAR_CH_LAYOUT + 4),
                        block_align: rd_i32(par, OFF_PAR_BLOCK_ALIGN),
                        bit_rate: rd_i64(par, OFF_PAR_BIT_RATE),
                        disposition: rd_i32(st, OFF_STREAM_DISPOSITION),
                        extradata,
                    });
                }
            }
            if streams.is_empty() {
                self.cleanup();
                return false;
            }
            let pkt = (api.av_packet_alloc)();
            if pkt.is_null() {
                self.cleanup();
                return false;
            }
            self.pkt = pkt;
            self.streams = streams;
            self.duration_ms = duration_ms;
            true
        }
    }

    fn streams(&self) -> &[MovieStream] {
        &self.streams
    }

    fn duration_ms(&self) -> f64 {
        self.duration_ms
    }

    fn read_packet(&mut self) -> Result<Option<MoviePacket>, String> {
        unsafe {
            if self.fmt.is_null() || self.pkt.is_null() {
                return Ok(None);
            }
            loop {
                (self.api.av_packet_unref)(self.pkt);
                let rc = (self.api.av_read_frame)(self.fmt, self.pkt);
                if rc < 0 {
                    return Ok(None);
                }
                let idx = rd_i32(self.pkt, OFF_PKT_STREAM_INDEX);
                if !self.streams.iter().any(|s| s.id == idx) {
                    (self.api.av_packet_unref)(self.pkt);
                    continue;
                }
                let data_ptr = rd_ptr(self.pkt, OFF_PKT_DATA);
                let size = rd_i32(self.pkt, OFF_PKT_SIZE);
                if data_ptr.is_null() || size <= 0 {
                    (self.api.av_packet_unref)(self.pkt);
                    continue;
                }
                let data = slice::from_raw_parts(data_ptr, size as usize).to_vec();
                let flags = rd_i32(self.pkt, OFF_PKT_FLAGS);
                let pts = rd_i64(self.pkt, OFF_PKT_PTS);
                let dts = rd_i64(self.pkt, OFF_PKT_DTS);
                let dur = rd_i64(self.pkt, OFF_PKT_DURATION);
                let (tbn, tbd) = self
                    .stream_timebases
                    .get(idx.max(0) as usize)
                    .copied()
                    .unwrap_or((0, 0));
                let fps = self
                    .stream_fps
                    .get(idx.max(0) as usize)
                    .copied()
                    .unwrap_or(0.0);
                let to_ms = |ticks: i64| -> f64 {
                    if tbd > 0 && tbn > 0 {
                        ticks as f64 * tbn as f64 / tbd as f64 * 1000.0
                    } else {
                        0.0
                    }
                };
                let mut pts_ms = if pts == AV_NOPTS_VALUE { f64::NAN } else { to_ms(pts) };
                let mut dts_ms = if dts == AV_NOPTS_VALUE { f64::NAN } else { to_ms(dts) };
                if pts_ms.is_nan() {
                    pts_ms = if dts_ms.is_finite() { dts_ms } else { 0.0 };
                }
                if dts_ms.is_nan() {
                    dts_ms = pts_ms;
                }
                pts_ms = (pts_ms - self.start_time_ms).max(0.0);
                dts_ms = (dts_ms - self.start_time_ms).max(0.0);
                let duration_ms = if dur > 0 {
                    to_ms(dur)
                } else if fps > 0.0 {
                    1000.0 / fps
                } else {
                    0.0
                };
                (self.api.av_packet_unref)(self.pkt);
                return Ok(Some(MoviePacket {
                    stream: idx,
                    data,
                    pts_ms,
                    dts_ms,
                    duration_ms,
                    keyframe: (flags & 1) != 0,
                }));
            }
        }
    }

    fn seek(&mut self, position_ms: f64) -> bool {
        unsafe {
            if self.fmt.is_null() {
                return false;
            }
            let ts = ((position_ms + self.start_time_ms) * 1000.0) as i64;
            if (self.api.av_seek_frame)(self.fmt, -1, ts, AVSEEK_FLAG_BACKWARD) < 0 {
                return false;
            }
            if !self.pkt.is_null() {
                (self.api.av_packet_unref)(self.pkt);
            }
            true
        }
    }
}

struct FfmpegDecoderCore {
    api: Arc<FfmpegApi>,
    ctx: *mut u8,
    frame: *mut u8,
    pkt: *mut u8,
    time_base_num: i32,
    time_base_den: i32,
    pending_pts: f64,
    pending_duration: f64,
}

unsafe impl Send for FfmpegDecoderCore {}

impl FfmpegDecoderCore {
    unsafe fn open(api: Arc<FfmpegApi>, stream: &MovieStream) -> Option<Self> {
        let codec = if stream.native_codec != 0 {
            (api.avcodec_find_decoder)(stream.native_codec as i32)
        } else {
            let name = CString::new(stream.codec.clone()).ok()?;
            (api.avcodec_find_decoder_by_name)(name.as_ptr())
        };
        if codec.is_null() {
            return None;
        }
        let ctx = (api.avcodec_alloc_context3)(codec);
        if ctx.is_null() {
            return None;
        }
        let par = (api.avcodec_parameters_alloc)();
        if par.is_null() {
            let mut c = ctx;
            (api.avcodec_free_context)(&mut c);
            return None;
        }
        wr_i32(
            par,
            OFF_PAR_CODEC_TYPE,
            if stream.kind == StreamKind::Video { 0 } else { 1 },
        );
        let cid = if stream.native_codec != 0 {
            stream.native_codec as i32
        } else {
            codec_id_from_name(&stream.codec)
        };
        wr_i32(par, OFF_PAR_CODEC_ID, cid);
        wr_u32(par, OFF_PAR_CODEC_TAG, stream.codec_tag);
        if !stream.extradata.is_empty() {
            let mem = (api.av_mallocz)(stream.extradata.len() + 64) as *mut u8;
            if mem.is_null() {
                let mut p = par;
                (api.avcodec_parameters_free)(&mut p);
                let mut c = ctx;
                (api.avcodec_free_context)(&mut c);
                return None;
            }
            ptr::copy_nonoverlapping(stream.extradata.as_ptr(), mem, stream.extradata.len());
            wr_ptr(par, OFF_PAR_EXTRADATA, mem);
            wr_i32(par, OFF_PAR_EXTRADATA_SIZE, stream.extradata.len() as i32);
        }
        wr_i32(par, OFF_PAR_FORMAT, -1);
        wr_i64(par, OFF_PAR_BIT_RATE, stream.bit_rate);
        wr_i32(par, OFF_PAR_WIDTH, stream.width);
        wr_i32(par, OFF_PAR_HEIGHT, stream.height);
        wr_i32(par, OFF_PAR_SAMPLE_ASPECT, stream.sample_aspect_num);
        wr_i32(par, OFF_PAR_SAMPLE_ASPECT + 4, stream.sample_aspect_den);
        wr_i32(par, OFF_PAR_SAMPLE_RATE, stream.sample_rate);
        wr_i32(par, OFF_PAR_BLOCK_ALIGN, stream.block_align);
        if stream.kind == StreamKind::Audio && stream.channels > 0 {
            let layout = par.add(OFF_PAR_CH_LAYOUT) as *mut AvChannelLayout;
            (api.av_channel_layout_default)(layout, stream.channels);
        }
        wr_i32(par, OFF_PAR_FRAMERATE, stream.fps_num);
        wr_i32(par, OFF_PAR_FRAMERATE + 4, stream.fps_den);
        let r = (api.avcodec_parameters_to_context)(ctx, par);
        let mut p = par;
        let mut c = ctx;
        (api.avcodec_parameters_free)(&mut p);
        if r < 0 {
            (api.avcodec_free_context)(&mut c);
            return None;
        }
        if (api.avcodec_open2)(c, codec, ptr::null_mut()) < 0 {
            (api.avcodec_free_context)(&mut c);
            return None;
        }
        let frame = (api.av_frame_alloc)();
        let pkt = (api.av_packet_alloc)();
        if frame.is_null() || pkt.is_null() {
            if !frame.is_null() {
                let mut f = frame;
                (api.av_frame_free)(&mut f);
            }
            if !pkt.is_null() {
                let mut q = pkt;
                (api.av_packet_free)(&mut q);
            }
            (api.avcodec_free_context)(&mut c);
            return None;
        }
        Some(FfmpegDecoderCore {
            api,
            ctx: c,
            frame,
            pkt,
            time_base_num: stream.time_base_num,
            time_base_den: stream.time_base_den,
            pending_pts: f64::NAN,
            pending_duration: 0.0,
        })
    }

    unsafe fn close(&mut self) {
        if !self.pkt.is_null() {
            (self.api.av_packet_free)(&mut self.pkt);
            self.pkt = ptr::null_mut();
        }
        if !self.frame.is_null() {
            (self.api.av_frame_free)(&mut self.frame);
            self.frame = ptr::null_mut();
        }
        if !self.ctx.is_null() {
            (self.api.avcodec_free_context)(&mut self.ctx);
            self.ctx = ptr::null_mut();
        }
    }

    unsafe fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String> {
        if self.ctx.is_null() || self.pkt.is_null() {
            return Ok(true);
        }
        (self.api.av_packet_unref)(self.pkt);
        let n = packet.data.len();
        if n == 0 || n > i32::MAX as usize {
            return Ok(true);
        }
        if (self.api.av_new_packet)(self.pkt, n as i32) < 0 {
            return Ok(true);
        }
        let data = rd_ptr(self.pkt, OFF_PKT_DATA);
        if data.is_null() {
            return Ok(true);
        }
        ptr::copy_nonoverlapping(packet.data.as_ptr(), data, n);
        let (pts_ticks, dts_ticks) = if packet.pts_ms.is_finite() {
            if self.time_base_num > 0 && self.time_base_den > 0 {
                let t = (packet.pts_ms / 1000.0 * self.time_base_den as f64
                    / self.time_base_num as f64)
                    .round() as i64;
                (t, t)
            } else {
                let t = packet.pts_ms.round() as i64;
                (t, t)
            }
        } else {
            (AV_NOPTS_VALUE, AV_NOPTS_VALUE)
        };
        wr_i64(self.pkt, OFF_PKT_PTS, pts_ticks);
        wr_i64(self.pkt, OFF_PKT_DTS, dts_ticks);
        wr_i32(self.pkt, OFF_PKT_STREAM_INDEX, 0);
        wr_i32(
            self.pkt,
            OFF_PKT_FLAGS,
            if packet.keyframe { 1 } else { 0 },
        );
        if packet.duration_ms > 0.0 && self.time_base_num > 0 && self.time_base_den > 0 {
            let d = (packet.duration_ms / 1000.0 * self.time_base_den as f64
                / self.time_base_num as f64)
                .round() as i64;
            wr_i64(self.pkt, OFF_PKT_DURATION, d);
        } else {
            wr_i64(self.pkt, OFF_PKT_DURATION, 0);
        }
        let rc = (self.api.avcodec_send_packet)(self.ctx, self.pkt);
        if rc == AVERROR_EAGAIN {
            return Ok(false);
        }
        if rc < 0 {
            return Ok(true);
        }
        self.pending_pts = packet.pts_ms;
        self.pending_duration = packet.duration_ms;
        Ok(true)
    }

    unsafe fn receive_frame(&mut self) -> bool {
        if self.ctx.is_null() || self.frame.is_null() {
            return false;
        }
        (self.api.av_frame_unref)(self.frame);
        (self.api.avcodec_receive_frame)(self.ctx, self.frame) >= 0
    }

    unsafe fn frame_pts_ms(&self) -> f64 {
        let mut ticks = rd_i64(self.frame, OFF_FRAME_BEST_EFFORT_TS);
        if ticks == AV_NOPTS_VALUE {
            ticks = rd_i64(self.frame, OFF_FRAME_PTS);
        }
        let ms = if ticks == AV_NOPTS_VALUE {
            f64::NAN
        } else if self.time_base_num > 0 && self.time_base_den > 0 {
            ticks as f64 * self.time_base_num as f64 / self.time_base_den as f64 * 1000.0
        } else {
            ticks as f64
        };
        if ms.is_finite() {
            ms
        } else if self.pending_pts.is_finite() {
            self.pending_pts
        } else {
            0.0
        }
    }

    unsafe fn drain_packet(&mut self) {
        if !self.ctx.is_null() {
            (self.api.avcodec_send_packet)(self.ctx, ptr::null());
        }
    }
}

impl Drop for FfmpegDecoderCore {
    fn drop(&mut self) {
        unsafe { self.close() };
    }
}

struct FfmpegVideoDecoder {
    api: Arc<FfmpegApi>,
    core: Option<FfmpegDecoderCore>,
    sws: *mut u8,
    sws_w: i32,
    sws_h: i32,
    sws_fmt: i32,
    queue: VecDeque<MovieFrame>,
}

unsafe impl Send for FfmpegVideoDecoder {}

impl FfmpegVideoDecoder {
    fn new(api: Arc<FfmpegApi>) -> Self {
        FfmpegVideoDecoder {
            api,
            core: None,
            sws: ptr::null_mut(),
            sws_w: 0,
            sws_h: 0,
            sws_fmt: -1,
            queue: VecDeque::new(),
        }
    }

    unsafe fn free_sws(&mut self) {
        if !self.sws.is_null() {
            (self.api.sws_freeContext)(self.sws);
            self.sws = ptr::null_mut();
        }
        self.sws_w = 0;
        self.sws_h = 0;
        self.sws_fmt = -1;
    }
}

impl Drop for FfmpegVideoDecoder {
    fn drop(&mut self) {
        unsafe { self.free_sws() };
    }
}

impl MovieDecoder for FfmpegVideoDecoder {
    fn name(&self) -> &'static str {
        "ffmpeg"
    }

    fn open(&mut self, stream: &MovieStream) -> bool {
        if stream.kind != StreamKind::Video {
            return false;
        }
        unsafe {
            self.core = FfmpegDecoderCore::open(self.api.clone(), stream);
            self.queue.clear();
            if self.core.is_some() {
                true
            } else {
                false
            }
        }
    }

    fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String> {
        let Some(core) = self.core.as_mut() else {
            return Ok(true);
        };
        unsafe { core.feed(packet) }
    }

    fn receive(&mut self) -> Option<MovieFrame> {
        if let Some(f) = self.queue.pop_front() {
            return Some(f);
        }
        let mut core = self.core.take()?;
        let out = unsafe { self.receive_from(&mut core) };
        self.core = Some(core);
        out
    }

    fn flush(&mut self) {
        if let Some(core) = self.core.as_mut() {
            unsafe {
                (core.api.avcodec_flush_buffers)(core.ctx);
            }
            core.pending_pts = f64::NAN;
        }
        self.queue.clear();
    }

    fn drain(&mut self) {
        if let Some(core) = self.core.as_mut() {
            unsafe { core.drain_packet() };
        }
    }
}

impl FfmpegVideoDecoder {
    unsafe fn receive_from(&mut self, core: &mut FfmpegDecoderCore) -> Option<MovieFrame> {
        loop {
            if !core.receive_frame() {
                return None;
            }
            let w = rd_i32(core.frame, OFF_FRAME_WIDTH);
            let h = rd_i32(core.frame, OFF_FRAME_HEIGHT);
            let fmt = rd_i32(core.frame, OFF_FRAME_FORMAT);
            if w <= 0 || h <= 0 || fmt < 0 {
                (core.api.av_frame_unref)(core.frame);
                continue;
            }
            if self.sws.is_null() || self.sws_w != w || self.sws_h != h || self.sws_fmt != fmt {
                self.free_sws();
                self.sws = (core.api.sws_getContext)(
                    w,
                    h,
                    fmt,
                    w,
                    h,
                    AV_PIX_FMT_RGBA,
                    SWS_BILINEAR,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                );
                self.sws_w = w;
                self.sws_h = h;
                self.sws_fmt = fmt;
                if self.sws.is_null() {
                    (core.api.av_frame_unref)(core.frame);
                    continue;
                }
            }
            let mut rgba = vec![0u8; w as usize * h as usize * 4];
            let mut dst_ptrs = [rgba.as_mut_ptr()];
            let dst_stride = [w * 4];
            let src_data = core.frame as *const *const u8;
            let src_stride = core.frame.add(OFF_FRAME_LINESIZE) as *const i32;
            let scaled = (core.api.sws_scale)(
                self.sws,
                src_data,
                src_stride,
                0,
                h,
                dst_ptrs.as_mut_ptr(),
                dst_stride.as_ptr(),
            );
            let pts_ms = core.frame_pts_ms().max(0.0);
            let duration_ms = if core.pending_duration.is_finite() {
                core.pending_duration
            } else {
                0.0
            };
            (core.api.av_frame_unref)(core.frame);
            if scaled <= 0 {
                continue;
            }
            return Some(MovieFrame::Video(VideoFrame {
                pts_ms,
                duration_ms,
                width: w as u32,
                height: h as u32,
                rgba,
            }));
        }
    }
}

struct FfmpegAudioDecoder {
    api: Arc<FfmpegApi>,
    core: Option<FfmpegDecoderCore>,
    swr: *mut u8,
    out_rate: i32,
    out_channels: i32,
    in_rate: i32,
    in_fmt: i32,
    in_channels: i32,
    queue: VecDeque<MovieFrame>,
}

unsafe impl Send for FfmpegAudioDecoder {}

impl FfmpegAudioDecoder {
    fn new(api: Arc<FfmpegApi>) -> Self {
        FfmpegAudioDecoder {
            api,
            core: None,
            swr: ptr::null_mut(),
            out_rate: 0,
            out_channels: 0,
            in_rate: -1,
            in_fmt: -1,
            in_channels: -1,
            queue: VecDeque::new(),
        }
    }

    unsafe fn free_swr(&mut self) {
        if !self.swr.is_null() {
            (self.api.swr_free)(&mut self.swr);
            self.swr = ptr::null_mut();
        }
        self.in_rate = -1;
        self.in_fmt = -1;
        self.in_channels = -1;
    }

    unsafe fn ensure_swr(&mut self, in_fmt: i32, in_rate: i32, in_ch: i32, frame: *mut u8) -> bool {
        if !self.swr.is_null()
            && self.in_fmt == in_fmt
            && self.in_rate == in_rate
            && self.in_channels == in_ch
        {
            return true;
        }
        self.free_swr();
        let api = &self.api;
        let mut out_layout = AvChannelLayout::default();
        (api.av_channel_layout_default)(&mut out_layout, self.out_channels);
        let mut in_fallback = AvChannelLayout::default();
        let in_layout_ptr = if in_ch > 0 {
            frame.add(OFF_FRAME_CH_LAYOUT) as *const AvChannelLayout
        } else {
            (api.av_channel_layout_default)(&mut in_fallback, self.out_channels);
            &in_fallback as *const AvChannelLayout
        };
        let mut swr: *mut u8 = ptr::null_mut();
        let rc = (api.swr_alloc_set_opts2)(
            &mut swr,
            &out_layout,
            AV_SAMPLE_FMT_FLT,
            self.out_rate,
            in_layout_ptr,
            in_fmt,
            in_rate,
            0,
            ptr::null_mut(),
        );
        (api.av_channel_layout_uninit)(&mut out_layout);
        if in_ch <= 0 {
            (api.av_channel_layout_uninit)(&mut in_fallback);
        }
        if rc < 0 || swr.is_null() {
            return false;
        }
        if (api.swr_init)(swr) < 0 {
            let mut s = swr;
            (api.swr_free)(&mut s);
            return false;
        }
        self.swr = swr;
        self.in_fmt = in_fmt;
        self.in_rate = in_rate;
        self.in_channels = in_ch;
        true
    }
}

impl Drop for FfmpegAudioDecoder {
    fn drop(&mut self) {
        unsafe { self.free_swr() };
    }
}

impl MovieDecoder for FfmpegAudioDecoder {
    fn name(&self) -> &'static str {
        "ffmpeg"
    }

    fn open(&mut self, stream: &MovieStream) -> bool {
        if stream.kind != StreamKind::Audio {
            return false;
        }
        self.out_rate = if stream.sample_rate > 0 {
            stream.sample_rate
        } else {
            44100
        };
        self.out_channels = if stream.channels > 0 {
            stream.channels
        } else {
            2
        };
        unsafe {
            self.free_swr();
            self.core = FfmpegDecoderCore::open(self.api.clone(), stream);
            self.queue.clear();
            self.core.is_some()
        }
    }

    fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String> {
        let Some(core) = self.core.as_mut() else {
            return Ok(true);
        };
        unsafe { core.feed(packet) }
    }

    fn receive(&mut self) -> Option<MovieFrame> {
        if let Some(f) = self.queue.pop_front() {
            return Some(f);
        }
        let mut core = self.core.take()?;
        let out = unsafe { self.receive_from(&mut core) };
        self.core = Some(core);
        out
    }

    fn flush(&mut self) {
        if let Some(core) = self.core.as_mut() {
            unsafe {
                (core.api.avcodec_flush_buffers)(core.ctx);
                if !self.swr.is_null() {
                    (core.api.swr_init)(self.swr);
                }
            }
            core.pending_pts = f64::NAN;
        }
        self.queue.clear();
    }

    fn drain(&mut self) {
        if let Some(core) = self.core.as_mut() {
            unsafe { core.drain_packet() };
        }
    }
}

impl FfmpegAudioDecoder {
    unsafe fn receive_from(&mut self, core: &mut FfmpegDecoderCore) -> Option<MovieFrame> {
        loop {
            if !core.receive_frame() {
                return None;
            }
            let nb_samples = rd_i32(core.frame, OFF_FRAME_NB_SAMPLES);
            let fmt = rd_i32(core.frame, OFF_FRAME_FORMAT);
            let mut rate = rd_i32(core.frame, OFF_FRAME_SAMPLE_RATE);
            let ch = rd_i32(core.frame, OFF_FRAME_CH_LAYOUT + 4);
            if nb_samples <= 0 || fmt < 0 {
                (core.api.av_frame_unref)(core.frame);
                continue;
            }
            if rate <= 0 {
                rate = self.out_rate;
            }
            if !self.ensure_swr(fmt, rate, ch, core.frame) {
                (core.api.av_frame_unref)(core.frame);
                return None;
            }
            let capacity = (core.api.swr_get_out_samples)(self.swr, nb_samples);
            if capacity <= 0 {
                (core.api.av_frame_unref)(core.frame);
                continue;
            }
            let out_ch = self.out_channels.max(1) as usize;
            let mut out = vec![0f32; capacity as usize * out_ch];
            let mut planes = [out.as_mut_ptr() as *mut u8];
            let in_ptr = rd_ptr(core.frame, OFF_FRAME_EXTENDED_DATA) as *const *const u8;
            let converted = (core.api.swr_convert)(
                self.swr,
                planes.as_mut_ptr(),
                capacity,
                in_ptr,
                nb_samples,
            );
            let pts_ms = core.frame_pts_ms().max(0.0);
            (core.api.av_frame_unref)(core.frame);
            if converted <= 0 {
                continue;
            }
            out.truncate(converted as usize * out_ch);
            return Some(MovieFrame::Audio(AudioFrame {
                pts_ms,
                sample_rate: self.out_rate.max(0) as u32,
                channels: out_ch as u32,
                samples: out,
            }));
        }
    }
}

pub struct FFmpegMovieBackend {
    api: Arc<FfmpegApi>,
}

impl FFmpegMovieBackend {
    pub fn load() -> Option<Self> {
        FfmpegApi::load().map(|api| FFmpegMovieBackend { api })
    }
}

impl MovieBackend for FFmpegMovieBackend {
    fn name(&self) -> &'static str {
        "ffmpeg"
    }

    fn priority(&self) -> i32 {
        0
    }

    fn create_demuxer(&self) -> Option<Box<dyn MovieDemuxer>> {
        Some(Box::new(FfmpegDemuxer::new(self.api.clone())))
    }

    fn create_decoder(&self, stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
        match stream.kind {
            StreamKind::Video => Some(Box::new(FfmpegVideoDecoder::new(self.api.clone()))),
            StreamKind::Audio => Some(Box::new(FfmpegAudioDecoder::new(self.api.clone()))),
        }
    }
}
