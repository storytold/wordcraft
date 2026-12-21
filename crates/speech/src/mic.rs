//! A microphone (the system default or one chosen by name) as a stream of mono sample blocks at
//! the device's own rate.
//!
//! The stream lives as long as the [`Microphone`] value, which must stay on the thread that
//! opened it (some audio back ends require that). Blocks go to a channel, so the audio
//! callback never waits for speech processing.

use std::sync::mpsc::Sender;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Data, SampleFormat};

use crate::SpeechError;

/// An open microphone; dropping it stops recording.
pub struct Microphone {
    _stream: cpal::Stream,
    /// Samples per second of the blocks it sends.
    pub rate: u32,
    /// The device's name, for the status line.
    pub name: String,
}

fn mic_err(e: impl std::fmt::Display) -> SpeechError {
    SpeechError(format!("microphone: {e}"))
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.to_string()).unwrap_or_else(|_| "Microphone".into())
}

/// The names of the input devices, as [`open`] takes them.
pub fn list() -> Vec<String> {
    cpal::default_host().input_devices().map(|ds| ds.map(|d| device_name(&d)).collect()).unwrap_or_default()
}

/// Opens the input device called `name` (the system default when `None`) and starts sending
/// mono blocks to `blocks`.
pub fn open(name: Option<&str>, blocks: Sender<Vec<f32>>) -> Result<Microphone, SpeechError> {
    let host = cpal::default_host();
    let device = match name {
        None => host.default_input_device().ok_or_else(|| SpeechError("there is no microphone".into()))?,
        Some(want) => host
            .input_devices()
            .map_err(mic_err)?
            .find(|d| device_name(d) == want)
            .ok_or_else(|| SpeechError(format!("the microphone \"{want}\" isn't connected")))?,
    };
    let name = device_name(&device);
    let supported = device.default_input_config().map_err(mic_err)?;
    let channels = usize::from(supported.channels()).max(1);
    let rate = supported.sample_rate();
    let format = supported.sample_format();
    let mono = move |interleaved: &mut dyn Iterator<Item = f32>| -> Vec<f32> {
        let all: Vec<f32> = interleaved.collect();
        all.chunks(channels).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect()
    };
    let callback = move |data: &Data, _: &cpal::InputCallbackInfo| {
        let block = match format {
            SampleFormat::F32 => data.as_slice::<f32>().map(|s| mono(&mut s.iter().copied())),
            SampleFormat::F64 => data.as_slice::<f64>().map(|s| mono(&mut s.iter().map(|v| *v as f32))),
            SampleFormat::I16 => data.as_slice::<i16>().map(|s| mono(&mut s.iter().map(|v| f32::from(*v) / 32_768.0))),
            SampleFormat::I32 => data.as_slice::<i32>().map(|s| mono(&mut s.iter().map(|v| *v as f32 / 2_147_483_648.0))),
            SampleFormat::U16 => data.as_slice::<u16>().map(|s| mono(&mut s.iter().map(|v| (f32::from(*v) - 32_768.0) / 32_768.0))),
            SampleFormat::I8 => data.as_slice::<i8>().map(|s| mono(&mut s.iter().map(|v| f32::from(*v) / 128.0))),
            SampleFormat::U8 => data.as_slice::<u8>().map(|s| mono(&mut s.iter().map(|v| (f32::from(*v) - 128.0) / 128.0))),
            _ => None,
        };
        if let Some(b) = block {
            // A closed channel means dictation is stopping; the stream is about to be dropped.
            let _ = blocks.send(b);
        }
    };
    let on_error = |e: cpal::Error| log::warn!("microphone: {e}");
    let stream = device.build_input_stream_raw(supported.config(), format, callback, on_error, None).map_err(mic_err)?;
    stream.play().map_err(mic_err)?;
    Ok(Microphone { _stream: stream, rate, name })
}
