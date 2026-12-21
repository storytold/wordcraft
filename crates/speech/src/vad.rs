//! Voice activity detection: the probability that a short frame of 16 kHz audio is speech.
//!
//! [`SileroVad`] runs Silero VAD (MIT, <https://github.com/snakers4/silero-vad>) with tract. The
//! model reads 512-sample frames (32 ms) with the previous frame's last 64 samples in front and
//! carries a recurrent state between frames, so one instance follows one stream.

use std::path::Path;

use tract_onnx::prelude::*;

use crate::SpeechError;

/// A voice activity detector.
pub trait Vad: Send {
    /// Samples per frame (16 kHz).
    fn frame_len(&self) -> usize;
    /// Probability (0…1) that `frame`, exactly [`Vad::frame_len`] samples, is speech.
    fn speech_probability(&mut self, frame: &[f32]) -> Result<f32, SpeechError>;
}

const SILERO_FRAME: usize = 512;
const SILERO_CONTEXT: usize = 64;

type Plan = TypedRunnableModel<TypedModel>;

/// Silero VAD v5 from its ONNX file.
pub struct SileroVad {
    plan: Plan,
    state: Tensor,
    context: [f32; SILERO_CONTEXT],
}

impl SileroVad {
    /// Loads `silero_vad.onnx`.
    pub fn load(path: &Path) -> Result<Self, SpeechError> {
        let model_err = |e: TractError| SpeechError(format!("{}: {e}", path.display()));
        let mut model = tract_onnx::onnx().model_for_path(path).map_err(model_err)?;
        model.set_input_fact(0, f32::fact([1, SILERO_FRAME + SILERO_CONTEXT]).into()).map_err(model_err)?;
        model.set_input_fact(1, f32::fact([2, 1, 128]).into()).map_err(model_err)?;
        model.set_input_fact(2, InferenceFact::from(tensor0(i64::from(crate::SAMPLE_RATE)))).map_err(model_err)?;
        let plan = model.into_optimized().and_then(|m| m.into_runnable()).map_err(model_err)?;
        let state = Tensor::zero::<f32>(&[2, 1, 128]).map_err(model_err)?;
        Ok(Self { plan, state, context: [0.0; SILERO_CONTEXT] })
    }
}

impl Vad for SileroVad {
    fn frame_len(&self) -> usize {
        SILERO_FRAME
    }

    fn speech_probability(&mut self, frame: &[f32]) -> Result<f32, SpeechError> {
        if frame.len() != SILERO_FRAME {
            return Err(SpeechError(format!("Silero VAD reads {SILERO_FRAME}-sample frames, got {}", frame.len())));
        }
        let err = |e: TractError| SpeechError(format!("Silero VAD: {e}"));
        let mut input = Vec::with_capacity(SILERO_FRAME + SILERO_CONTEXT);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);
        let input = Tensor::from_shape(&[1, SILERO_FRAME + SILERO_CONTEXT], &input).map_err(err)?;
        let out = self.plan.run(tvec!(input.into(), self.state.clone().into(), tensor0(i64::from(crate::SAMPLE_RATE)).into())).map_err(err)?;
        let p = out[0].as_slice::<f32>().map_err(err)?.first().copied().unwrap_or(0.0);
        self.state = out[1].clone().into_tensor();
        self.context.copy_from_slice(&frame[SILERO_FRAME - SILERO_CONTEXT..]);
        Ok(p.clamp(0.0, 1.0))
    }
}
