//! Phase vocoder DSP (port of reference `core/utils/PhaseVocoderDSP.cpp`).
//!
//! The module owns the full analysis/synthesis DSP plus the parameter block
//! shared between the TJS `PhaseVocoder` object (main thread) and the
//! WaveSoundBuffer filter chain (decode thread).

/// Parameters shared between the `PhaseVocoder` TJS object and its filter
/// instances (reference `tTJSNI_PhaseVocoder::Update` copies these into the
/// DSP instance).
#[derive(Clone, Copy, Debug)]
pub struct PhaseVocoderParams {
    pub window: u32,
    pub overlap: u32,
    pub pitch: f32,
    pub time: f32,
}

impl Default for PhaseVocoderParams {
    fn default() -> Self {
        PhaseVocoderParams {
            window: 4096,
            overlap: 0,
            pitch: 1.0,
            time: 1.0,
        }
    }
}
