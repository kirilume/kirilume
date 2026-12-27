//! Built-in Rust movie backend: pure-Rust MP4/ISO-BMFF demuxing, H.264 video
//! decoding (`rust_h264`) and Symphonia audio decoding.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use symphonia::core::audio::{Channels, SampleBuffer};
use symphonia::core::codecs::{
    CodecParameters, CodecType, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_FLAC,
    CODEC_TYPE_MP3, CODEC_TYPE_PCM_F32LE, CODEC_TYPE_PCM_S16BE, CODEC_TYPE_PCM_S16LE,
    CODEC_TYPE_VORBIS,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, Packet as SymphoniaPacket};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::media::movie::{
    AudioFrame, MovieBackend, MovieDecoder, MovieDemuxer, MovieFrame, MoviePacket, MovieStream,
    StreamKind, VideoFrame,
};
use crate::media::video::{parse_mp4_video, H264Stream, Mp4VideoInfo};

struct ArcSource {
    data: Arc<Vec<u8>>,
    pos: u64,
}

impl Read for ArcSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let start = (self.pos as usize).min(self.data.len());
        let end = (start + buf.len()).min(self.data.len());
        let n = end - start;
        buf[..n].copy_from_slice(&self.data[start..end]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for ArcSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(v) => v as i64,
            SeekFrom::End(v) => self.data.len() as i64 + v,
            SeekFrom::Current(v) => self.pos as i64 + v,
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative seek",
            ));
        }
        self.pos = (target as usize).min(self.data.len()) as u64;
        Ok(self.pos)
    }
}

impl MediaSource for ArcSource {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.data.len() as u64)
    }
}

fn symphonia_codec_name(codec: CodecType) -> &'static str {
    if codec == CODEC_TYPE_AAC {
        "aac"
    } else if codec == CODEC_TYPE_MP3 {
        "mp3"
    } else if codec == CODEC_TYPE_VORBIS {
        "vorbis"
    } else if codec == CODEC_TYPE_FLAC {
        "flac"
    } else if codec == CODEC_TYPE_PCM_S16LE {
        "pcm_s16le"
    } else if codec == CODEC_TYPE_PCM_S16BE {
        "pcm_s16be"
    } else if codec == CODEC_TYPE_PCM_F32LE {
        "pcm_f32le"
    } else {
        "audio"
    }
}

fn symphonia_codec_type(name: &str) -> Option<CodecType> {
    match name {
        "aac" => Some(CODEC_TYPE_AAC),
        "mp3" => Some(CODEC_TYPE_MP3),
        "vorbis" => Some(CODEC_TYPE_VORBIS),
        "flac" => Some(CODEC_TYPE_FLAC),
        "pcm_s16le" => Some(CODEC_TYPE_PCM_S16LE),
        "pcm_s16be" => Some(CODEC_TYPE_PCM_S16BE),
        "pcm_f32le" => Some(CODEC_TYPE_PCM_F32LE),
        _ => None,
    }
}

fn channel_mask(count: usize) -> Channels {
    match count {
        0 | 1 => Channels::FRONT_LEFT,
        2 => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
        n => {
            let all = Channels::all();
            let mut mask = Channels::empty();
            for ch in all.iter().take(n) {
                mask |= ch;
            }
            mask
        }
    }
}

struct SymphoniaAudioSource {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    track_id: u32,
    time_base: f64,
}

struct RustMp4Demuxer {
    data: Arc<Vec<u8>>,
    info: Option<Mp4VideoInfo>,
    streams: Vec<MovieStream>,
    video_index: usize,
    key_length_size: usize,
    audio: Option<SymphoniaAudioSource>,
}

impl RustMp4Demuxer {
    fn new() -> Self {
        RustMp4Demuxer {
            data: Arc::new(Vec::new()),
            info: None,
            streams: Vec::new(),
            video_index: 0,
            key_length_size: 4,
            audio: None,
        }
    }

    fn try_open_audio(
        data: &Arc<Vec<u8>>,
        hint: &str,
    ) -> Option<(MovieStream, SymphoniaAudioSource)> {
        let mut h = Hint::new();
        let ext = hint
            .rsplit('.')
            .next()
            .filter(|e| !e.is_empty() && e.len() <= 5)
            .unwrap_or("");
        if data.len() > 12 && &data[4..8] == b"ftyp" {
            h.with_extension("mp4");
        } else if !ext.is_empty() {
            h.with_extension(ext);
        }
        let source = ArcSource {
            data: data.clone(),
            pos: 0,
        };
        let mss = MediaSourceStream::new(Box::new(source), Default::default());
        let probed = symphonia::default::get_probe()
            .format(
                &h,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .ok()?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| {
                t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL
                    && t.codec_params.sample_rate.is_some()
            })?
            .clone();
        let params = &track.codec_params;
        let codec = symphonia_codec_name(params.codec);
        let time_base = params
            .time_base
            .map(|tb| tb.numer as f64 / tb.denom.max(1) as f64)
            .unwrap_or(0.0);
        let channels = params
            .channels
            .map(|c| c.count() as i32)
            .or_else(|| params.channel_layout.map(|l| l.into_channels().count() as i32))
            .unwrap_or(0);
        let duration_secs = match (params.n_frames, params.time_base) {
            (Some(n), Some(tb)) => n as f64 * tb.numer as f64 / tb.denom.max(1) as f64,
            _ => 0.0,
        };
        let stream = MovieStream {
            kind: StreamKind::Audio,
            id: 1,
            codec: codec.to_string(),
            native_codec: 0,
            codec_tag: 0,
            time_base_num: params.time_base.map(|tb| tb.numer as i32).unwrap_or(0),
            time_base_den: params.time_base.map(|tb| tb.denom as i32).unwrap_or(0),
            duration_ms: duration_secs * 1000.0,
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 0,
            sample_aspect_num: 0,
            sample_aspect_den: 0,
            sample_rate: params.sample_rate.unwrap_or(0) as i32,
            channels,
            block_align: 0,
            bit_rate: 0,
            disposition: 0,
            extradata: params
                .extra_data
                .as_ref()
                .map(|d| d.to_vec())
                .unwrap_or_default(),
        };
        let src = SymphoniaAudioSource {
            format,
            track_id: track.id,
            time_base,
        };
        Some((stream, src))
    }
}

impl MovieDemuxer for RustMp4Demuxer {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn open(&mut self, data: Arc<Vec<u8>>, hint: &str) -> bool {
        let info = match parse_mp4_video(&data) {
            Ok(i) => i,
            Err(_) => return false,
        };
        let fps = info.fps;
        let (fps_num, fps_den) = if fps > 0.0 {
            ((fps * 1000.0).round() as i32, 1000)
        } else {
            (0, 0)
        };
        let mut streams = vec![MovieStream {
            kind: StreamKind::Video,
            id: 0,
            codec: "h264".to_string(),
            native_codec: 0,
            codec_tag: 0,
            time_base_num: 1,
            time_base_den: info.timescale.max(1) as i32,
            duration_ms: info.duration_ms as f64,
            width: info.width as i32,
            height: info.height as i32,
            fps_num,
            fps_den,
            sample_aspect_num: 1,
            sample_aspect_den: 1,
            sample_rate: 0,
            channels: 0,
            block_align: 0,
            bit_rate: 0,
            disposition: 0,
            extradata: info.avcc.clone(),
        }];
        let audio = Self::try_open_audio(&data, hint);
        if let Some((stream, _)) = &audio {
            streams.push(stream.clone());
        }
        self.audio = audio.map(|(_, src)| src);
        self.streams = streams;
        self.video_index = 0;
        self.key_length_size = info
            .avcc
            .get(4)
            .map(|b| (b & 3) as usize + 1)
            .unwrap_or(4);
        self.info = Some(info);
        self.data = data;
        true
    }

    fn streams(&self) -> &[MovieStream] {
        &self.streams
    }

    fn duration_ms(&self) -> f64 {
        self.info
            .as_ref()
            .map(|i| i.total_time_ms as f64)
            .unwrap_or(0.0)
    }

    fn read_packet(&mut self) -> Result<Option<MoviePacket>, String> {
        let Some(info) = self.info.as_ref() else {
            return Ok(None);
        };
        if self.video_index < info.samples.len() {
            let s = &info.samples[self.video_index];
            self.video_index += 1;
            let end = s.offset.saturating_add(s.size);
            if end > self.data.len() {
                return Ok(None);
            }
            let bytes = self.data[s.offset..end].to_vec();
            let tb_ms = 1000.0 / info.timescale.max(1) as f64;
            let pts_ms = (s.cts - info.edit_media_time) as f64 * tb_ms;
            let dts_ms = (s.dts - info.edit_media_time) as f64 * tb_ms;
            let keyframe = bytes
                .get(self.key_length_size)
                .map(|b| ((b >> 1) & 0x7f) == 5)
                .unwrap_or(false);
            return Ok(Some(MoviePacket {
                stream: 0,
                data: bytes,
                pts_ms: pts_ms.max(0.0),
                dts_ms: dts_ms.max(0.0),
                duration_ms: s.duration as f64 * tb_ms,
                keyframe,
            }));
        }
        let Some(audio) = self.audio.as_mut() else {
            return Ok(None);
        };
        loop {
            match audio.format.next_packet() {
                Ok(pkt) => {
                    if pkt.track_id() != audio.track_id {
                        continue;
                    }
                    let pts_ms = pkt.ts as f64 * audio.time_base * 1000.0;
                    let dur_ms = pkt.dur as f64 * audio.time_base * 1000.0;
                    return Ok(Some(MoviePacket {
                        stream: 1,
                        data: pkt.data.to_vec(),
                        pts_ms,
                        dts_ms: pts_ms,
                        duration_ms: dur_ms,
                        keyframe: true,
                    }));
                }
                Err(_) => {
                    self.audio = None;
                    return Ok(None);
                }
            }
        }
    }
}

struct RustH264Decoder {
    avcc: Vec<u8>,
    stream: Option<H264Stream>,
    queue: VecDeque<MovieFrame>,
}

impl RustH264Decoder {
    fn new() -> Self {
        RustH264Decoder {
            avcc: Vec::new(),
            stream: None,
            queue: VecDeque::new(),
        }
    }
}

impl MovieDecoder for RustH264Decoder {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn open(&mut self, stream: &MovieStream) -> bool {
        if stream.kind != StreamKind::Video || !stream.codec.eq_ignore_ascii_case("h264") {
            return false;
        }
        let Ok(dec) = H264Stream::new(&stream.extradata) else {
            return false;
        };
        self.avcc = stream.extradata.clone();
        self.stream = Some(dec);
        self.queue.clear();
        true
    }

    fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(true);
        };
        let pts = packet.pts_ms.round() as i64;
        let frames = match stream.feed(&packet.data, pts) {
            Ok(f) => f,
            Err(_) => return Ok(true),
        };
        for (p, yuv) in frames {
            let width = yuv.width;
            let height = yuv.height;
            let rgba = yuv.to_rgba();
            self.queue.push_back(MovieFrame::Video(VideoFrame {
                pts_ms: p as f64,
                duration_ms: packet.duration_ms,
                width,
                height,
                rgba,
            }));
        }
        Ok(true)
    }

    fn receive(&mut self) -> Option<MovieFrame> {
        self.queue.pop_front()
    }

    fn flush(&mut self) {
        self.queue.clear();
        self.stream = H264Stream::new(&self.avcc).ok();
    }

    fn drain(&mut self) {
        if let Some(stream) = self.stream.as_mut() {
            for (p, yuv) in stream.flush() {
                let width = yuv.width;
                let height = yuv.height;
                let rgba = yuv.to_rgba();
                self.queue.push_back(MovieFrame::Video(VideoFrame {
                    pts_ms: p as f64,
                    duration_ms: 0.0,
                    width,
                    height,
                    rgba,
                }));
            }
        }
    }
}

struct RustSymphoniaDecoder {
    decoder: Option<Box<dyn Decoder>>,
    queue: VecDeque<MovieFrame>,
}

impl RustSymphoniaDecoder {
    fn new() -> Self {
        RustSymphoniaDecoder {
            decoder: None,
            queue: VecDeque::new(),
        }
    }
}

impl MovieDecoder for RustSymphoniaDecoder {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn open(&mut self, stream: &MovieStream) -> bool {
        if stream.kind != StreamKind::Audio {
            return false;
        }
        let Some(codec_type) = symphonia_codec_type(&stream.codec) else {
            return false;
        };
        let mut params = CodecParameters::new();
        params.for_codec(codec_type);
        if stream.sample_rate > 0 {
            params.with_sample_rate(stream.sample_rate as u32);
        }
        if stream.channels > 0 {
            params.with_channels(channel_mask(stream.channels as usize));
        }
        if !stream.extradata.is_empty() {
            params.with_extra_data(stream.extradata.clone().into_boxed_slice());
        }
        let Ok(dec) = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
        else {
            return false;
        };
        self.decoder = Some(dec);
        self.queue.clear();
        true
    }

    fn feed(&mut self, packet: &MoviePacket) -> Result<bool, String> {
        let Some(decoder) = self.decoder.as_mut() else {
            return Ok(true);
        };
        let pkt = SymphoniaPacket::new_from_slice(0, 0, 0, &packet.data);
        match decoder.decode(&pkt) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                sbuf.copy_interleaved_ref(decoded);
                let samples = sbuf.samples().to_vec();
                if !samples.is_empty() {
                    self.queue.push_back(MovieFrame::Audio(AudioFrame {
                        pts_ms: packet.pts_ms,
                        sample_rate: spec.rate,
                        channels: spec.channels.count() as u32,
                        samples,
                    }));
                }
                Ok(true)
            }
            Err(SymphoniaError::DecodeError(_)) => Ok(true),
            Err(SymphoniaError::IoError(_)) => Ok(true),
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                Ok(true)
            }
            Err(_) => Ok(true),
        }
    }

    fn receive(&mut self) -> Option<MovieFrame> {
        self.queue.pop_front()
    }

    fn flush(&mut self) {
        if let Some(dec) = self.decoder.as_mut() {
            dec.reset();
        }
        self.queue.clear();
    }
}

pub struct RustMovieBackend;

impl MovieBackend for RustMovieBackend {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn priority(&self) -> i32 {
        10
    }

    fn create_demuxer(&self) -> Option<Box<dyn MovieDemuxer>> {
        Some(Box::new(RustMp4Demuxer::new()))
    }

    fn create_decoder(&self, stream: &MovieStream) -> Option<Box<dyn MovieDecoder>> {
        match stream.kind {
            StreamKind::Video => Some(Box::new(RustH264Decoder::new())),
            StreamKind::Audio => Some(Box::new(RustSymphoniaDecoder::new())),
        }
    }
}
