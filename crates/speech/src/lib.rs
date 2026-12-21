//! Speech recognition on the user's own computer, for Dictate.
//!
//! Audio from the microphone (or a WAV file) is converted to 16 kHz mono, a voice activity
//! detector scores each short frame, the [`segmenter`] cuts the stream into phrases at the
//! speaker's pauses, and a recognizer writes each phrase down. Everything runs locally in pure
//! Rust: Whisper and GigaAM in candle (on the GPU on a Mac), Silero VAD in tract and the GigaAM
//! voice detector in candle. Models are files the user downloads; nothing is fetched by this
//! crate.
//!
//! The pieces that need no model ([`segmenter`], [`resample`], [`wav`]) build everywhere; the
//! models and the microphone exist on the desktop only.

pub mod resample;
pub mod segmenter;
pub mod settings;
pub mod wav;

#[cfg(not(target_arch = "wasm32"))]
pub mod api;
#[cfg(not(target_arch = "wasm32"))]
pub mod dictation;
#[cfg(not(target_arch = "wasm32"))]
pub mod gigaam;
#[cfg(not(target_arch = "wasm32"))]
pub mod mic;
#[cfg(not(target_arch = "wasm32"))]
pub mod vad;
#[cfg(not(target_arch = "wasm32"))]
pub mod whisper;

pub use settings::{Engine, Settings, VadKind};

/// The rate every model here reads.
pub const SAMPLE_RATE: u32 = 16_000;

/// What went wrong, worded for the person dictating.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct SpeechError(pub String);
