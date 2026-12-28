//! Media: images, fonts, audio and video decoding plus replaceable movie
//! demuxer/decoder backends.

pub mod audio;
pub mod audio_engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod ffmpeg_backend;
pub mod font;
pub mod image;
pub mod movie;
pub mod phase_vocoder;
pub mod rust_backend;
pub mod video;

pub use audio::{decode_audio, decode_audio_i16, Pcm16Buffer, PcmBuffer};
