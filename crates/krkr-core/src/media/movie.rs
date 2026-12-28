//! Replaceable movie demuxer/decoder subsystem (mirrors the original
//! `TVPMovieBackend` / `iTVPMovieDemuxer` / `iTVPMovieDecoder` design).
//!
//! Backends are registered in a priority-ordered table. Opening a movie tries
//! each backend's demuxer in priority order; each track's decoder is likewise
//! chosen from the first backend that accepts the stream. Backends can be
//! added, replaced or removed at any time through the global registry.

use std::sync::{Arc, Mutex, OnceLock};

pub const NO_TIME_MS: f64 = f64::NAN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
}

/// Neutral description of one container stream.
#[derive(Clone, Debug)]
pub struct MovieStream {
    pub kind: StreamKind,
    /// Stream id used by packets returned from the demuxer.
    pub id: i32,
    /// Canonical lower-case codec name (`"h264"`, `"aac"`, ...).
    pub codec: String,
    /// Backend-native codec id (only meaningful to decoders of that backend;
    /// 0 when the stream came from another backend).
    pub native_codec: u32,
    pub codec_tag: u32,
    pub time_base_num: i32,
    pub time_base_den: i32,
    pub duration_ms: f64,
    pub width: i32,
    pub height: i32,
    pub fps_num: i32,
    pub fps_den: i32,
    pub sample_aspect_num: i32,
    pub sample_aspect_den: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub block_align: i32,
    pub bit_rate: i64,
    pub disposition: i32,
    pub extradata: Vec<u8>,
}

impl MovieStream {
    pub fn fps(&self) -> f64 {
        if self.fps_den > 0 && self.fps_num > 0 {
            self.fps_num as f64 / self.fps_den as f64
        } else {
            0.0
        }
    }

    pub fn time_base(&self) -> f64 {
        if self.time_base_den > 0 && self.time_base_num > 0 {
            self.time_base_num as f64 / self.time_base_den as f64
        } else {
            0.0
        }
    }
}

/// One compressed packet read from the container.
#[derive(Clone, Debug)]
pub struct MoviePacket {
    pub stream: i32,
    pub data: Vec<u8>,
    pub pts_ms: f64,
    pub dts_ms: f64,
    pub duration_ms: f64,
    pub keyframe: bool,
}

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub pts_ms: f64,
    pub duration_ms: f64,
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub pts_ms: f64,
    pub sample_rate: u32,
    pub channels: u32,
    /// Interleaved `f32` samples.
    pub samples: Vec<f32>,
}

#[derive(Clone, Debug)]
pub enum MovieFrame {
    Video(VideoFrame),
    Audio(AudioFrame),
}

/// Demuxer interface (`iTVPMovieDemuxer`).
pub trait MovieDemuxer: Send {
    fn name(&self) -> &'static str;
    /// Open the container. Returning false lets the registry try the next
    /// backend's demuxer.
    fn open(&mut self, data: Arc<Vec<u8>>, hint: &str) -> bool;
    fn streams(&self) -> &[MovieStream];
    fn duration_ms(&self) -> f64;
    /// Read the next packet; `Ok(None)` marks end of stream.
    fn read_packet(&mut self) -> Result<Option<MoviePacket>, String>;
    /// Seek hint for streaming-aware backends; unsupported backends return false.
    fn seek(&mut self, _position_ms: f64) -> bool {
        false
    }
}

/// Unified audio/video decoder interface (`iTVPMovieDecoder`).
pub trait MovieDecoder: Send {
    fn name(&self) -> &'static str;
    /// Initialize for `stream`; returning false lets the registry try the next
    /// backend's decoder.
    fn open(&mut self, stream: &MovieStream) -> bool;
    /// Feed one compressed packet. `Ok(false)` means the decoder needs frames
    /// received before this packet can be accepted.
    fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String>;
    /// Pull one decoded frame, if available.
    fn receive(&mut self) -> Option<MovieFrame>;
    fn flush(&mut self);
    /// Signal end of input so buffered frames are emitted by `receive`.
    fn drain(&mut self) {}
}

/// One backend (`iTVPMovieBackend`). Higher priority is tried first.
pub trait MovieBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn priority(&self) -> i32 {
        0
    }
    fn create_demuxer(&self) -> Option<Box<dyn MovieDemuxer>> {
        None
    }
    fn create_decoder(&self, _stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
        None
    }
}

/// Priority-ordered backend registry.
#[derive(Default)]
pub struct MovieRegistry {
    backends: Vec<Arc<dyn MovieBackend>>,
}

impl MovieRegistry {
    pub fn new() -> Self {
        MovieRegistry {
            backends: Vec::new(),
        }
    }

    pub fn with_defaults() -> Self {
        let mut reg = MovieRegistry::new();
        reg.add(Arc::new(crate::media::rust_backend::RustMovieBackend));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ff) = crate::media::ffmpeg_backend::FFmpegMovieBackend::load() {
            reg.add(Arc::new(ff));
        }
        reg
    }

    /// Register a backend (idempotent by name, like the C++ registry).
    pub fn add(&mut self, backend: Arc<dyn MovieBackend>) {
        if self.backends.iter().any(|b| b.name() == backend.name()) {
            return;
        }
        self.backends.push(backend);
        self.sort();
    }

    /// Replace an existing backend with the same name, or add it if absent.
    pub fn replace(&mut self, backend: Arc<dyn MovieBackend>) {
        if let Some(slot) = self
            .backends
            .iter_mut()
            .find(|b| b.name() == backend.name())
        {
            *slot = backend;
        } else {
            self.backends.push(backend);
        }
        self.sort();
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.backends.len();
        self.backends.retain(|b| b.name() != name);
        self.backends.len() != before
    }

    pub fn clear(&mut self) {
        self.backends.clear();
    }

    fn sort(&mut self) {
        // Stable sort keeps registration order for equal priorities.
        self.backends.sort_by_key(|b| -b.priority());
    }

    pub fn names(&self) -> Vec<String> {
        self.backends.iter().map(|b| b.name().to_string()).collect()
    }

    pub fn backends(&self) -> Vec<Arc<dyn MovieBackend>> {
        self.backends.clone()
    }

    pub fn open_demuxer(
        &self,
        data: Arc<Vec<u8>>,
        hint: &str,
    ) -> Option<Box<dyn MovieDemuxer>> {
        for backend in self.backends() {
            let Some(mut demuxer) = backend.create_demuxer() else {
                continue;
            };
            if demuxer.open(data.clone(), hint) {
                return Some(demuxer);
            }
        }
        None
    }

    pub fn create_decoder(&self, stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
        for backend in self.backends() {
            let Some(mut decoder) = backend.create_decoder(stream) else {
                continue;
            };
            if decoder.open(stream) {
                return Some(decoder);
            }
        }
        None
    }
}

fn global_registry() -> &'static Mutex<MovieRegistry> {
    static REGISTRY: OnceLock<Mutex<MovieRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(MovieRegistry::with_defaults()))
}

pub fn register_movie_backend(backend: Arc<dyn MovieBackend>) {
    if let Ok(mut reg) = global_registry().lock() {
        reg.add(backend);
    }
}

pub fn replace_movie_backend(backend: Arc<dyn MovieBackend>) {
    if let Ok(mut reg) = global_registry().lock() {
        reg.replace(backend);
    }
}

pub fn remove_movie_backend(name: &str) -> bool {
    global_registry()
        .lock()
        .map(|mut reg| reg.remove(name))
        .unwrap_or(false)
}

/// Snapshot of registered backend names, in priority order.
pub fn movie_backend_names() -> Vec<String> {
    global_registry()
        .lock()
        .map(|reg| reg.names())
        .unwrap_or_default()
}

pub fn open_movie_demuxer(data: Arc<Vec<u8>>, hint: &str) -> Option<Box<dyn MovieDemuxer>> {
    let backends = global_registry()
        .lock()
        .map(|reg| reg.backends())
        .unwrap_or_default();
    for backend in backends {
        let Some(mut demuxer) = backend.create_demuxer() else {
            continue;
        };
        if demuxer.open(data.clone(), hint) {
            return Some(demuxer);
        }
    }
    None
}

pub fn create_movie_decoder(stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
    let backends = global_registry()
        .lock()
        .map(|reg| reg.backends())
        .unwrap_or_default();
    for backend in backends {
        let Some(mut decoder) = backend.create_decoder(stream) else {
            continue;
        };
        if decoder.open(stream) {
            return Some(decoder);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NamedBackend {
        name: &'static str,
        priority: i32,
        tag: &'static str,
    }
    impl MovieBackend for NamedBackend {
        fn name(&self) -> &'static str {
            self.name
        }
        fn priority(&self) -> i32 {
            self.priority
        }
        fn create_demuxer(&self) -> Option<Box<dyn MovieDemuxer>> {
            Some(Box::new(MockDemuxer { name: self.name, tag: self.tag }))
        }
        fn create_decoder(&self, _stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
            Some(Box::new(MockDecoder { name: self.name, tag: self.tag }))
        }
    }
    struct MockDemuxer {
        name: &'static str,
        tag: &'static str,
    }
    impl MovieDemuxer for MockDemuxer {
        fn name(&self) -> &'static str {
            self.name
        }
        fn open(&mut self, _data: Arc<Vec<u8>>, _hint: &str) -> bool {
            self.tag != "reject"
        }
        fn streams(&self) -> &[MovieStream] {
            &[]
        }
        fn duration_ms(&self) -> f64 {
            0.0
        }
        fn read_packet(&mut self) -> Result<Option<MoviePacket>, String> {
            Ok(None)
        }
    }
    struct MockDecoder {
        name: &'static str,
        tag: &'static str,
    }
    impl MovieDecoder for MockDecoder {
        fn name(&self) -> &'static str {
            self.name
        }
        fn open(&mut self, _stream: &MovieStream) -> bool {
            self.tag != "reject"
        }
        fn feed(&mut self, _packet: &MoviePacket) -> Result<bool, String> {
            Ok(true)
        }
        fn receive(&mut self) -> Option<MovieFrame> {
            None
        }
        fn flush(&mut self) {}
    }

    fn dummy_stream() -> MovieStream {
        MovieStream {
            kind: StreamKind::Video,
            id: 0,
            codec: "h264".to_string(),
            native_codec: 0,
            codec_tag: 0,
            time_base_num: 1,
            time_base_den: 1000,
            duration_ms: 0.0,
            width: 16,
            height: 16,
            fps_num: 25,
            fps_den: 1,
            sample_aspect_num: 1,
            sample_aspect_den: 1,
            sample_rate: 0,
            channels: 0,
            block_align: 0,
            bit_rate: 0,
            disposition: 0,
            extradata: Vec::new(),
        }
    }

    #[test]
    fn registry_orders_adds_replaces_removes() {
        let mut reg = MovieRegistry::new();
        reg.add(Arc::new(NamedBackend {
            name: "low",
            priority: 0,
            tag: "ok",
        }));
        reg.add(Arc::new(NamedBackend {
            name: "high",
            priority: 10,
            tag: "ok",
        }));
        reg.add(Arc::new(NamedBackend {
            name: "high",
            priority: 99,
            tag: "ignored",
        }));
        assert_eq!(reg.names(), vec!["high".to_string(), "low".to_string()]);
        let data = Arc::new(Vec::new());
        let demux = reg.open_demuxer(data.clone(), "").unwrap();
        assert_eq!(demux.name(), "high");

        // A rejecting high-priority backend falls through to the next one.
        reg.replace(Arc::new(NamedBackend {
            name: "high",
            priority: 20,
            tag: "reject",
        }));
        assert_eq!(reg.open_demuxer(data.clone(), "").unwrap().name(), "low");
        let dec = reg.create_decoder(&dummy_stream()).unwrap();
        assert_eq!(dec.name(), "low");

        assert!(reg.remove("high"));
        assert!(!reg.remove("missing"));
        assert_eq!(reg.names(), vec!["low".to_string()]);
        assert_eq!(reg.create_decoder(&dummy_stream()).unwrap().name(), "low");
    }
}
